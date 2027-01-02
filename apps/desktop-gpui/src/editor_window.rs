//! The editor window -- `routes/editor/` shell, project load, real rendered
//! frames, and playback.
//!
//! E1 built the 1275x800 window, the three regions at their exact dimensions
//! and frame 0 of a real project on screen; E2 made the transport real:
//! play/pause on the button and on Space, a live playhead and clock driven by
//! `on_state_change`, click and drag-scrub seeking on the timeline, and the
//! source's end-of-media stop. E3 drew the whole timeline strip and E4 made it
//! **write**: selection, trim, move, split, create, delete, undo/redo and the
//! debounced save, all of whose maths lives in [`crate::editor_edits`]. The
//! config sidebar's controls still come later, so every affordance that unit
//! owns renders **in place and disabled** rather than being left out -- the
//! layout is the deliverable, and a sidebar missing its rail would not be one.
//!
//! Three seams matter here, all proved by `tests/editor_frame0.rs` first:
//!
//! * **`preview_tx` is the only thing that produces a picture.** `seek_to` and
//!   `set_playhead_position` have identical bodies and move nothing but
//!   `state.playhead_position`. The initial frame comes from
//!   `preview_tx.send_modify(|v| *v = Some((0, fps, resolution_base)))`, which
//!   is exactly what `lib.rs:6617-6618` does after creating an instance.
//! * **`RenderedFrame` is row-padded** to wgpu's 256-byte copy alignment, and
//!   its bytes are RGBA while gpui's sprite atlas wants BGRA. Both conversions
//!   happen in [`frame_image`].
//! * **`ProjectRecordingsMeta::new` panics** (`.expect("Failed to read display
//!   video")`, `crates/rendering/src/project_recordings.rs:127`) on a bundle
//!   whose display track will not open. [`preflight`] runs that exact call
//!   under `catch_unwind` on a background thread before `EditorInstance::new`
//!   ever sees the path, so a corrupt `.cap` becomes an in-window error state
//!   instead of taking the process down.
//!
//! E2 adds a fourth: **`on_state_change` and `frame_cb` are both called from
//! foreign threads** -- the `cap-playback` OS thread and tokio workers -- so
//! neither may touch a gpui `Context`. Both go through channels drained on the
//! main thread ([`PlayheadSignal`], the frame pump), and every transport call
//! that locks `instance.state` runs on the tokio runtime ([`run_transport`]).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use cap_cursor_info::CursorFamily;
use cap_editor::{EditorFrameOutput, EditorInstance, EditorState};
use cap_project::caption_words::caption_text_from_words;
use cap_project::{
    ClipSpeedAudioMode, Cursors, ProjectConfiguration, RecordingMeta, RecordingMetaInner,
    StudioRecordingMeta, TimelineConfiguration, XY,
};
use cap_rendering::{FrameLayout, ProjectRecordingsMeta, RenderedFrame};
#[cfg(target_os = "macos")]
use core_foundation::base::TCFType;
#[cfg(target_os = "macos")]
use core_video::pixel_buffer::{CVPixelBuffer, CVPixelBufferRef};
use gpui::{
    Animation, AnimationExt as _, AppContext as _, Bounds, Context, Entity, FocusHandle,
    FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, RenderImage, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, Subscription, WeakEntity, Window,
    div, point, prelude::FluentBuilder, px, svg,
};

use crate::i18n::tr;
use crate::theme::LocaleFont as _;
use crate::{
    editor_audio::{AudioImportRequest, probe_audio_duration, replace_audio_asset},
    editor_edits::{self as edits, DragBounds, Hit, ProjectHistory, SPLIT_SNAP_PX, Selection},
    editor_export::ExportUi,
    project_save::PendingProjectSave,
    store::SettingsEnum,
    theme::Theme,
    ui,
};

mod blank_start;
mod clip_reorder;
mod enhance;
mod frame;
mod frame_image_menu;
mod loading;
mod markers;
mod quick_tools;
mod scenes;
mod snap;
mod style_preset_ui;
mod timeline_tools;
mod transitions;
mod voiceover;

pub(crate) use blank_start::blank_canvas_untouched;

// ---------------------------------------------------------------------------
// Window geometry
// ---------------------------------------------------------------------------

/// `.inner_size(1275.0, 800.0)` / `.min_inner_size(1275.0, 800.0)` on the
/// `ShowCapWindow::Editor` arm (`windows.rs:1934-1935`), and the same pair
/// again from `CapWindowId::Editor::min_size` (`windows.rs:1112`).
pub const EDITOR_WIDTH: f32 = 1275.;
pub const EDITOR_HEIGHT: f32 = 800.;

/// `CapWindowId::Editor::traffic_lights_position` is
/// `Some(Some(LogicalPosition::new(20.0, 32.0)))` (`windows.rs:1092-1094`) --
/// but the Tauri inset is NOT the button's top-left corner.
/// `position_window_controls` (`platform/macos/delegates.rs`) builds a
/// titlebar of height `button_height + inset.y`, centers the buttons in it and
/// nudges them 4px down, which lands the close button's top-left at
/// `(inset.x, inset.y / 2 + 4)` -- button height cancels out. gpui's
/// `traffic_light_position` IS the literal top-left, so the value here is the
/// resolved position, not the raw Tauri inset: (20, 32) -> (20, 20).
pub const TRAFFIC_LIGHTS: Option<Point<Pixels>> = Some(point(px(20.), px(20.)));

// ---------------------------------------------------------------------------
// Preview numbers -- the app's, not the crate's
// ---------------------------------------------------------------------------

/// `FPS = 60` (`routes/editor/context.ts:148`), mirrored in Rust as
/// `EDITOR_PREVIEW_FPS` (`apps/desktop/src-tauri/src/lib.rs:146`). FPS is not
/// a constant inside `cap-editor` -- it is a parameter on `start_playback` and
/// on the `preview_tx` tuple, so the app owns it.
pub const EDITOR_PREVIEW_FPS: u32 = 60;

const PREVIEW_SPEED_BUTTON_WIDTH: f32 = 46.;

/// `OUTPUT_SIZE = { x: 1920, y: 1080 }` (`context.ts:150-153`,
/// `lib.rs:147`).
const EDITOR_OUTPUT_SIZE: XY<u32> = XY { x: 1920, y: 1080 };

pub fn preview_resolution(quality: crate::store::EditorPreviewQuality) -> XY<u32> {
    let scale = quality.scale();
    let width = ((EDITOR_OUTPUT_SIZE.x as f32 * scale).round() as u32)
        .max(4)
        .div_ceil(4)
        * 4;
    let height = ((EDITOR_OUTPUT_SIZE.y as f32 * scale).round() as u32)
        .max(2)
        .div_ceil(2)
        * 2;
    XY::new(width, height)
}

pub fn default_preview_resolution() -> XY<u32> {
    preview_resolution(crate::store::EditorPreviewQuality::Half)
}

/// A mouse wheel turn rather than a touchpad swipe. Touchpads report pixels
/// everywhere but X11, which reports both in lines: whole lines for a wheel
/// notch and fractions for a touchpad.
fn mouse_wheel_lines(delta: &gpui::ScrollDelta) -> bool {
    match delta {
        gpui::ScrollDelta::Lines(lines) => {
            !cfg!(target_os = "linux") || (lines.x.fract() == 0. && lines.y.fract() == 0.)
        }
        gpui::ScrollDelta::Pixels(_) => false,
    }
}

/// The last frame a paused request renders; later requests are clamped to it
/// (`EditorInstance::spawn_preview_renderer`).
fn last_preview_frame(duration: f64) -> Option<u32> {
    if duration <= 0.0 {
        return None;
    }
    let fps = f64::from(EDITOR_PREVIEW_FPS);
    let mut last = ((duration * fps).ceil() as u32).saturating_sub(1);
    if f64::from(last) / fps >= duration {
        last = last.saturating_sub(1);
    }
    Some(last)
}

/// Whether a frame of `shown` output pixels is magnified on a canvas of
/// `canvas` device pixels. The output keeps the canvas's aspect, so one side
/// reaching the canvas (within the renderer's rounding) means it is drawn 1:1.
fn sharp_preview_needed(canvas: [u32; 2], shown: (f32, f32)) -> bool {
    let covers = |shown: f32, canvas: u32| shown >= canvas as f32 * 0.98;
    canvas[0] > 0 && canvas[1] > 0 && !covers(shown.0, canvas[0]) && !covers(shown.1, canvas[1])
}

// ---------------------------------------------------------------------------
// Shell metrics (`routes/editor/Editor.tsx:77-82`)
// ---------------------------------------------------------------------------

const DEFAULT_TIMELINE_HEIGHT: f32 = 260.;
/// The reference height the player/timeline split scales against on a short
/// viewport. It is not the floor -- see [`timeline::MIN_HUG_HEIGHT`].
pub const MIN_TIMELINE_HEIGHT: f32 = 240.;
/// The player card's floor: both control rows plus a stage worth looking at.
const MIN_PLAYER_HEIGHT: f32 = 320.;

/// The player's two control rows: the actions toolbar across the top of the
/// card, the transport across the bottom.
const PLAYER_TOOLBAR_HEIGHT: f32 = 44.;
const PLAYER_BAR_HEIGHT: f32 = 48.;

/// The resize grip: a hit zone straddling the 8px gap between the player row
/// and the timeline card, with the pill drawn in the middle of the gap.
const RESIZE_GRIP_HEIGHT: f32 = 14.;
const RESIZE_GRIP_TOP: f32 = -11.;
const RESIZE_GRIP_PILL_TOP: f32 = 5.;

/// The magnetic radius for a segment drag, in pixels. Shift disables it, the
/// same as the canvas overlays' snap.
const DRAG_SNAP_PX: f64 = 8.;

/// Blip's `TIMELINE_RESIZE_DURATION`: releasing a ghost trim glides every clip
/// box into its packed position over this window, on a quintic ease-out.
const CLIP_RESIZE_ANIM_DURATION: Duration = Duration::from_millis(180);
const CLIP_RESIZE_ANIM_TICK: Duration = Duration::from_millis(16);

/// The header row.
const HEADER_HEIGHT: f32 = 52.;
/// How wide the recording name may grow before it clips. It still gives way
/// to the header's buttons in a narrow window.
const TITLE_MAX_WIDTH: f32 = 480.;

/// `w-104 min-w-104` on the sidebar column (`Editor.tsx:728`). Tailwind v4
/// arbitrary spacing: 104 x 0.25rem = 26rem = 416px. The column also carries
/// `ml-2`, i.e. an 8px gutter.
pub(crate) const SIDEBAR_WIDTH: f32 = 416.;
/// The sidebar's tab rail.
pub(crate) const SIDEBAR_TAB_BAR_HEIGHT: f32 = 46.;

/// `padding = 4` inside `PreviewCanvas` (`Player.tsx:566`).
const PLAYER_CANVAS_PADDING: f32 = 4.;

#[derive(Clone, Copy, Debug)]
struct EditorVerticalLayout {
    player_min_height: f32,
    timeline_height: f32,
}

impl EditorVerticalLayout {
    fn new(viewport_height: f32, preferred_timeline_height: f32) -> Self {
        // The header, the 8px gap between the player row and the timeline, and
        // the 8px gutter under the timeline card.
        let available = (viewport_height - HEADER_HEIGHT - 16.).max(0.);
        let scale = (available / (MIN_PLAYER_HEIGHT + MIN_TIMELINE_HEIGHT)).min(1.);
        let player_min_height = MIN_PLAYER_HEIGHT * scale;
        // The floor is one visible row, not the reference split: a project with
        // three tracks hugs to well under `MIN_TIMELINE_HEIGHT`.
        let timeline_min_height = (MIN_TIMELINE_HEIGHT * scale).min(timeline::MIN_HUG_HEIGHT);
        Self {
            player_min_height,
            timeline_height: preferred_timeline_height.clamp(
                timeline_min_height,
                (available - player_min_height).max(timeline_min_height),
            ),
        }
    }
}

const PRESETS_MENU_WIDTH: f32 = 520.;
const PRESET_SUBMENU_WIDTH: f32 = 208.;
const PRESET_SUBMENU_HEIGHT: f32 = 5. * 32. + 4. * 2. + 8.;
const POPOVER_WINDOW_INSET: f32 = 8.;

/// A look in miniature: its background, the recording as a rounded card at
/// the look's padding with its shadow and frame, and its keys in the
/// corner.
/// Every setting a look changes, as (icon, label) chips, worded with the
/// sidebar's own names for them.
fn look_changes(look: &crate::looks::Look) -> Vec<(&'static str, String)> {
    use crate::looks::LookBackground;
    use cap_project::FrameStyle;
    let mut changes = Vec::new();
    use crate::i18n::tr::editor::sidebar::{layout, source};
    changes.push(match look.background {
        LookBackground::Wallpaper(_) => ("icons/image.svg", source::wallpaper().to_string()),
        LookBackground::Gradient { .. } => ("icons/palette.svg", source::gradient().to_string()),
        LookBackground::Color(_) => ("icons/palette.svg", source::color().to_string()),
        LookBackground::Animated(name) => (
            "icons/square-play.svg",
            format!("{} · {name}", source::animated()),
        ),
    });
    changes.push((
        "icons/padding.svg",
        format!("{} {}%", layout::padding(), look.padding),
    ));
    changes.push((
        "icons/corners.svg",
        format!("{} {}%", layout::rounded_corners(), look.rounding),
    ));
    if look.shadow.0 > 0.0 {
        changes.push((
            "icons/shadow.svg",
            format!(
                "{} {}%",
                tr::editor::sidebar::shadow::title(),
                look.shadow.0
            ),
        ));
    }
    if look.border.is_some() {
        changes.push((
            "icons/square.svg",
            tr::editor::sidebar::border::title().to_string(),
        ));
    }
    if let Some((style, _)) = look.frame {
        let name = match style {
            FrameStyle::Browser => tr::editor::window::frame::browser().to_string(),
            FrameStyle::MacOS => "macOS".to_string(),
            _ => tr::editor::window::frame::heading().to_string(),
        };
        changes.push(("icons/app-window.svg", name));
    }
    changes.push((
        "icons/mouse-pointer-2.svg",
        format!(
            "{} {}%",
            tr::editor::sidebar::tab::cursor(),
            look.pointer.size
        ),
    ));
    if look.pointer.ripple {
        changes.push((
            "icons/circle.svg",
            tr::editor::sidebar::cursor::click_ripple().to_string(),
        ));
    }
    changes.push((
        "icons/bg-blur.svg",
        format!(
            "{} {}%",
            tr::editor::sidebar::layout::motion_blur(),
            (look.pointer.motion_blur * 100.0).round() as i32
        ),
    ));
    changes
}

fn look_preview(
    theme: &crate::theme::Theme,
    look: &crate::looks::Look,
    image: Option<Arc<gpui::RenderImage>>,
    selected: bool,
) -> gpui::Div {
    use crate::looks::LookBackground;
    use cap_rendering::keycaps::{KeycapStyle, KeycapTheme};
    use gpui::StyledImage as _;
    const HEIGHT: f32 = 72.;
    let rgb = |c: [u16; 3]| -> Hsla {
        gpui::Rgba {
            r: c[0] as f32 / 255.,
            g: c[1] as f32 / 255.,
            b: c[2] as f32 / 255.,
            a: 1.,
        }
        .into()
    };
    let pad = (look.padding as f32 * 1.05).clamp(5., 16.);
    let radius = (look.rounding as f32 * 0.55).clamp(2., 8.);
    let (app, line) = if look.dark_app {
        (gpui::rgb(0x1d1d21), gpui::hsla(0., 0., 1., 0.14))
    } else {
        (gpui::rgb(0xffffff), gpui::hsla(0., 0., 0., 0.08))
    };
    let frame = look.frame.map(|(style, _)| style);
    let window =
        div()
            .absolute()
            .left(px(pad))
            .right(px(pad))
            .top(px(pad * 0.8))
            .bottom(px(pad * 0.8))
            .rounded(px(radius))
            .bg(app)
            .overflow_hidden()
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., (look.shadow.0 / 100.) * 0.55),
                offset: gpui::point(px(0.), px(3.)),
                blur_radius: px(10.),
                spread_radius: px(0.),
                inset: false,
            }])
            .when_some(look.border, |this, _| {
                this.border_1().border_color(gpui::hsla(0., 0., 1., 0.35))
            })
            .flex()
            .flex_col()
            .when(
                matches!(
                    frame,
                    Some(cap_project::FrameStyle::MacOS | cap_project::FrameStyle::Browser)
                ),
                |this| {
                    this.child(
                        div()
                            .h(px(8.))
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .px(px(4.))
                            .bg(gpui::rgb(0xececee))
                            .children([0xff5f57_u32, 0xfebc2e, 0x28c840].map(|color| {
                                div().size(px(3.)).rounded_full().bg(gpui::rgb(color))
                            }))
                            .when(frame == Some(cap_project::FrameStyle::Browser), |bar| {
                                bar.child(
                                    div()
                                        .ml(px(6.))
                                        .h(px(4.))
                                        .w(px(26.))
                                        .rounded(px(2.))
                                        .bg(gpui::rgb(0xffffff)),
                                )
                            }),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .p(px(5.))
                    .child(div().h(px(3.)).w(px(28.)).rounded(px(2.)).bg(line))
                    .child(div().h(px(3.)).w(px(40.)).rounded(px(2.)).bg(line))
                    .child(div().h(px(3.)).w(px(22.)).rounded(px(2.)).bg(line)),
            );
    let style = KeycapStyle::from_setting(&cap_project::KeyboardSettings::platform_style());
    let key_theme = KeycapTheme::from_setting(look.keys.theme);
    let keys = div()
        .absolute()
        .right(px(5.))
        .bottom(px(4.))
        .flex()
        .flex_row()
        .items_end()
        .gap(px(2.))
        .child(crate::editor_tabs::key_chip_sized(
            style, key_theme, "⌘", true, 14.,
        ))
        .child(crate::editor_tabs::key_chip_sized(
            style, key_theme, "K", false, 14.,
        ));
    div()
        .relative()
        .h(px(HEIGHT))
        .w_full()
        .rounded(px(9.))
        .overflow_hidden()
        .map(|this| match (look.background, image) {
            (LookBackground::Wallpaper(_), Some(image)) => this.child(
                gpui::img(image)
                    .absolute()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            ),
            (LookBackground::Gradient { from, to, angle }, _) => this.bg(gpui::linear_gradient(
                angle as f32,
                gpui::linear_color_stop(rgb(from), 0.),
                gpui::linear_color_stop(rgb(to), 1.),
            )),
            (LookBackground::Color(color), _) => this.bg(rgb(color)),
            (LookBackground::Animated(name), _) => {
                match crate::looks::animated_background_ends(name) {
                    Some((first, last)) => this.bg(gpui::linear_gradient(
                        135.,
                        gpui::linear_color_stop(rgb(first), 0.),
                        gpui::linear_color_stop(rgb(last), 1.),
                    )),
                    _ => this.bg(Hsla::from(theme.editor.ctl_active)),
                }
            }
            _ => this.bg(Hsla::from(theme.editor.ctl_active)),
        })
        .child(window)
        .child(keys)
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(9.))
                .border_1()
                .border_color(gpui::hsla(0., 0., 0., 0.08))
                .when(selected, |this| {
                    this.border_2()
                        .border_color(Hsla::from(theme.editor.accent))
                }),
        )
}

/// The per-preset submenu sits beside the menu, aligned with the row that
/// summoned it: to the right when it fits, otherwise flipped to the left, and
/// never past the window's bottom edge.
fn preset_submenu_origin(
    menu_origin: gpui::Point<Pixels>,
    click: gpui::Point<Pixels>,
    viewport: gpui::Size<Pixels>,
) -> gpui::Point<Pixels> {
    let viewport_width: f32 = viewport.width.into();
    let viewport_height: f32 = viewport.height.into();
    let menu_x: f32 = menu_origin.x.into();
    let right = menu_x + PRESETS_MENU_WIDTH + 4.;
    let x = if right + PRESET_SUBMENU_WIDTH + POPOVER_WINDOW_INSET <= viewport_width {
        right
    } else {
        (menu_x - PRESET_SUBMENU_WIDTH - 4.).max(POPOVER_WINDOW_INSET)
    };
    let row_top: f32 = f32::from(click.y) - 20.;
    let max_y =
        (viewport_height - PRESET_SUBMENU_HEIGHT - POPOVER_WINDOW_INSET).max(POPOVER_WINDOW_INSET);
    point(px(x), px(row_top.clamp(POPOVER_WINDOW_INSET, max_y)))
}

fn compact_header_controls(viewport_width: f32, windows: bool, captions: bool) -> bool {
    let actions_width = if captions { 416. } else { 304. };
    let caption_controls_width = if windows { 138. } else { 0. };
    viewport_width < actions_width * 2. + 144. + caption_controls_width
}

#[cfg(target_os = "linux")]
pub(crate) fn prefer_maximized(width: f32, height: f32) -> bool {
    height < MIN_PLAYER_HEIGHT + MIN_TIMELINE_HEIGHT + HEADER_HEIGHT + 16.
        || compact_header_controls(width, false, true)
}

fn overlay_side_panel(viewport_width: f32) -> bool {
    viewport_width < 16. + SIDEBAR_WIDTH + crate::editor_side_panel::PANEL_GAP + 480.
}

fn editor_player_width(viewport_width: f32, panel_width: f32) -> f32 {
    let reserved = if overlay_side_panel(viewport_width) {
        0.
    } else {
        panel_width + crate::editor_side_panel::PANEL_GAP
    };
    (viewport_width - reserved - 16. - 2.).max(0.)
}

// ---------------------------------------------------------------------------
// Timeline metrics -- all of them now live in [`crate::editor_timeline`],
// which owns the strip itself (`routes/editor/Timeline/index.tsx:62-68`).
// ---------------------------------------------------------------------------

use crate::editor_timeline::{
    self as timeline, ADD_TRACK_OPTIONS, MINIMAP_HEIGHT, SCROLL_BODY_PADDING_RIGHT, START_SNAP_PX,
    TIMELINE_BOTTOM_PADDING, TIMELINE_CARD_BORDER, TIMELINE_HEADER_HEIGHT, TIMELINE_PADDING,
    TIMELINE_SLOT_PADDING, TIMELINE_TOP_PADDING, TRACK_GUTTER, TRACK_ICON_WIDTH, TRACK_ROW_GAP,
    TimelineModel, TimelineView, TrackKind, TrackLanes, TrackRow, Transform,
};

// ---------------------------------------------------------------------------
// Letterboxing
// ---------------------------------------------------------------------------

/// `PreviewCanvas`'s fit maths (`Player.tsx:566-601`), verbatim: subtract the
/// 4px padding from both axes, then fit the frame's aspect inside what is
/// left. With no frame yet the source defaults to 1920x1080 (`:567-568`).
///
/// Returns the on-screen size of the frame, in logical pixels.
pub fn letterbox(container: (f32, f32), frame: (f32, f32)) -> (f32, f32) {
    let available_width = (container.0 - PLAYER_CANVAS_PADDING * 2.).max(0.);
    let available_height = (container.1 - PLAYER_CANVAS_PADDING * 2.).max(0.);

    let container_aspect = if available_width == 0. || available_height == 0. {
        1.
    } else {
        available_width / available_height
    };
    let frame_aspect = if frame.0 == 0. || frame.1 == 0. {
        container_aspect
    } else {
        frame.0 / frame.1
    };

    if frame_aspect < container_aspect {
        (available_height * frame_aspect, available_height)
    } else {
        (available_width, available_width / frame_aspect)
    }
}

fn frame_seconds(frame: u32) -> f64 {
    frame as f64 / EDITOR_PREVIEW_FPS as f64
}

/// The new end of a timeline that an edit shortened past the playhead.
fn playhead_past_end(playhead: f64, total: f64) -> Option<f64> {
    (total > 0.0 && playhead > total).then_some(total)
}

/// Where a seek leaves the playhead. Paused, the engine echoes the seek back
/// as `playhead_changed(frame)`; storing the frame's own time makes that echo
/// a no-op instead of a second whole-editor rebuild for every scrub step.
fn seeked_playhead(time: f64, frame: u32, playing: bool) -> f64 {
    if playing { time } else { frame_seconds(frame) }
}

/// The part of a frame layout the canvas overlay draws from. Every caption,
/// preset or manual, has a box on the canvas, and the overlay only draws
/// while the player is hovered or dragged, so a new caption under the
/// playhead only rebuilds the editor when its box could be on screen.
/// Hovering the player rebuilds the editor anyway, which picks up the latest
/// box.
fn canvas_hit_layout(layout: FrameLayout, overlay_live: bool) -> FrameLayout {
    FrameLayout {
        caption: layout.caption.filter(|_| overlay_live),
        ..layout
    }
}

/// Where each of a run of keys added by hand lands in `start..end`: back to
/// back as laid out, squeezed in proportion when less room than they asked
/// for was free, so every one lands inside it.
fn manual_run_spans(runs: &[cap_project::ManualKeyRun], start: f64, end: f64) -> Vec<(f64, f64)> {
    let requested = runs
        .last()
        .map_or(0.0, |run| run.offset + run.length)
        .max(1e-9);
    let scale = ((end - start) / requested).min(1.0);
    runs.iter()
        .map(|run| {
            let run_start = start + run.offset * scale;
            (run_start, (run_start + run.length * scale).min(end))
        })
        .collect()
}

/// A run's key presses, squeezed in step with the run when it was given less
/// room than it asked for, so every press lands inside it.
fn manual_run_keys(
    run: &cap_project::ManualKeyRun,
    span: f64,
) -> Vec<cap_project::KeyPressDisplay> {
    let scale = if run.length > 0.0 {
        (span / run.length).clamp(0.0, 1.0)
    } else {
        1.0
    };
    cap_project::manual_key_presses(&run.text)
        .into_iter()
        .map(|mut key| {
            key.time_offset *= scale;
            key
        })
        .collect()
}

/// A hand-made key's presses, squeezed in step when the key has less room
/// than its text asks for, so every press (and the beat to read the last
/// one) lands inside it.
pub(crate) fn fit_manual_keys(
    mut keys: Vec<cap_project::KeyPressDisplay>,
    span: f64,
) -> Vec<cap_project::KeyPressDisplay> {
    let needed = cap_project::manual_key_length(&keys);
    let last = keys
        .iter()
        .map(|key| key.time_offset / 1000.0)
        .fold(0.0_f64, f64::max);
    if needed <= span || last <= 0.0 {
        return keys;
    }
    // The beat to read the last key stays whole while there is room for it;
    // the presses share whatever is left.
    let read = needed - last;
    let scale = if span > read {
        (span - read) / last
    } else {
        span / needed
    }
    .clamp(0.0, 1.0);
    for key in &mut keys {
        key.time_offset *= scale;
    }
    keys
}

fn frame_layout_requires_editor_invalidation(
    first_frame: bool,
    playing: bool,
    layout_changed: bool,
    cleared_drag_rect: bool,
) -> bool {
    first_frame || cleared_drag_rect || (!playing && layout_changed)
}

// ---------------------------------------------------------------------------
// Loading a project
// ---------------------------------------------------------------------------

/// What the shell needs off the bundle before (and independently of) the
/// renderer: the header's name, the timeline's clips, and the two sidebar tabs
/// whose disabled state is data-driven.
#[derive(Debug, Clone)]
pub struct ProjectSummary {
    pub recordings: Arc<ProjectRecordingsMeta>,
    /// `meta().prettyName` -- the header's editable name.
    pub pretty_name: String,
    /// Every track the timeline draws, derived from the bundle's own
    /// `project-config.json`. Replaced once the instance exists, because
    /// `EditorInstance::new` synthesises a timeline for a raw bundle.
    pub timeline: TimelineModel,
    /// `timeline.duration()`, the transport's total.
    pub duration: f64,
    /// The camera tab is disabled when every segment has `camera === null`
    /// (`ConfigSidebar.tsx:602-604`).
    pub has_camera: bool,
    /// The cursor tab is disabled on `!meta().hasRecordedCursorData`
    /// (`ConfigSidebar.tsx:610`).
    pub has_cursor_data: bool,
    /// The asset family the recorded cursor shapes belong to, which the style
    /// picker highlights as "Recorded" and falls back to while the project's
    /// own type is `Auto`.
    pub recorded_cursor_family: Option<CursorFamily>,
    /// `editorInstance.recordings.segments[i].display.duration` -- the ceiling
    /// a clip's end handle trims out to (`TL/ClipTrack.tsx:1160-1162`).
    pub clip_display_durations: Vec<f64>,
    /// `editorInstance.recordingDuration` (`lib.rs:3114` =
    /// `recordings.duration()`), the other half of that clamp.
    pub recording_duration: f64,
    /// Whether the bundle has more than one recording clip, which decides
    /// `"Clip"` vs `"Clip N"`. Kept so the model can be rebuilt after an edit.
    pub multiple_clips: bool,
    pub has_microphone: bool,
    pub has_system_audio: bool,
    pub has_stereo_mic: bool,
    /// `editorInstance.recordings.segments.length`, which is what
    /// `SyncOffsetsConfig` iterates: offsets are per *recording* clip.
    pub recording_clips: usize,
    /// Each recording clip's display and camera frame rate as the recorder
    /// stored it in `recording-meta.json`: the rate it captured at, where the
    /// probed rate in `recordings` is the track's average.
    pub recorded_fps: Vec<(u32, Option<u32>)>,
    /// The platform the recording was made on, whose keyboard an older
    /// project's keys follow, as the renderer draws them.
    pub platform: Option<cap_project::Platform>,
    /// Started empty rather than recorded: no key presses to generate from.
    pub blank: bool,
    /// A recording in the project captured key presses (one imported into a
    /// blank project counts), so its keys can be generated.
    pub has_keyboard_capture: bool,
}

/// Validate a `.cap` before handing it to `EditorInstance::new`.
///
/// Two classes of failure are separated here on purpose:
///
/// * the ones `EditorInstance::new` already returns as `Err` (missing path,
///   unparseable meta, a non-studio recording, zero segments) -- reproduced so
///   the window can say *which*, and so the panicking call below is never
///   reached with input it cannot survive;
/// * the one it does **not**: `ProjectRecordingsMeta::new` `.expect()`s on a
///   display or camera track it cannot open, which aborts the whole app if it
///   unwinds out of the renderer's task. It is a plain synchronous function,
///   so running it here under `catch_unwind` -- on a background thread, in
///   Rust-only frames, never across an objc boundary -- converts the panic
///   into a message. The validated metadata is reused by `EditorInstance`.
///
/// Blocking; callers run it on the background executor.
pub fn preflight(path: &std::path::Path) -> Result<ProjectSummary, String> {
    if !path.exists() {
        return Err(tr::editor::window::open::not_found(path.display()));
    }

    crate::unused_media::settle(path).map_err(tr::editor::window::open::meta_failed)?;

    // Repairs tracks older recorders stamped at the wrong rate, and display
    // fps that finalization replaced with the average rate, before anything
    // reads them. Non-fatal: the editor opens the files as they are.
    match cap_recording::track_heal::heal_stretched_tracks(path) {
        Ok(true) => tracing::info!(?path, "Healed recording tracks"),
        Ok(false) => {}
        Err(error) => tracing::warn!(?path, "Track heal check failed: {error:#}"),
    }

    let meta =
        RecordingMeta::load_for_project(path).map_err(tr::editor::window::open::meta_failed)?;

    let RecordingMetaInner::Studio(studio) = &meta.inner else {
        return Err(tr::editor::window::open::not_studio().to_string());
    };

    let (segment_count, has_camera, multiple_recording_segments) = match studio.as_ref() {
        StudioRecordingMeta::SingleSegment { segment } => (1, segment.camera.is_some(), false),
        StudioRecordingMeta::MultipleSegments { inner } => (
            inner.segments.len(),
            inner.segments.iter().any(|s| s.camera.is_some()),
            inner.segments.len() > 1,
        ),
    };

    if segment_count == 0 {
        return Err(tr::editor::window::open::no_segments().to_string());
    }

    // The panicking call, contained. `AssertUnwindSafe` because neither
    // borrow escapes the closure and nothing is left half-mutated by an
    // unwind here -- the value is constructed and dropped inside it.
    let owned_path = path.to_path_buf();
    let recordings = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ProjectRecordingsMeta::new(&owned_path, studio.as_ref())
    }))
    .map_err(|_| tr::editor::window::open::damaged().to_string())?
    .map_err(tr::editor::window::open::media_failed)?;
    let recordings = Arc::new(recordings);

    // `RecordingMeta::project_config()` loads `project-config.json` (falling
    // back to the default) and overlays `captions.json` -- the same read
    // `EditorInstance::new` starts from, so the timeline shown here is the one
    // that will be rendered.
    let mut config = meta.project_config();
    // With no persisted timeline `EditorInstance::new` synthesises one from
    // the per-segment display durations (`editor_instance.rs:210-230`) and
    // writes it back. Synthesise the same shape here so the strip is not empty
    // for the second or two before the instance exists -- the timeline the
    // instance hands over then replaces it wholesale.
    if config.timeline.is_none() {
        config.timeline = Some(cap_project::TimelineConfiguration {
            segments: recordings
                .segments
                .iter()
                .enumerate()
                .map(|(index, segment)| cap_project::TimelineSegment {
                    recording_clip: index as u32,
                    timescale: 1.0,
                    start: 0.0,
                    end: segment.duration(),
                    name: None,
                    speed_audio_mode: None,
                    hide_cursor: None,
                    voice_eq: None,
                    volume: None,
                })
                .collect(),
            // `TimelineConfiguration` has no `Default`, so the eight other
            // track vectors are spelled out empty.
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            camera3d_segments: Vec::new(),
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
        });
    }

    let timeline = TimelineModel::build_for(
        &config,
        has_camera,
        multiple_recording_segments,
        meta.platform.as_ref(),
    );
    let duration = timeline.total_duration;

    Ok(ProjectSummary {
        platform: meta.platform.clone(),
        blank: studio.is_blank(),
        has_keyboard_capture: cap_project::project_has_keyboard_capture(&meta),
        recordings: recordings.clone(),
        pretty_name: meta.pretty_name.clone(),
        timeline,
        duration: duration.max(0.0),
        has_camera,
        has_cursor_data: has_recorded_cursor_data(&meta, studio.as_ref()),
        recorded_cursor_family: recorded_cursor_family(studio.as_ref()),
        clip_display_durations: recordings
            .segments
            .iter()
            .map(|segment| segment.display.duration)
            .collect(),
        recording_duration: recordings.duration(),
        multiple_clips: multiple_recording_segments,
        has_microphone: recordings
            .segments
            .iter()
            .any(|segment| segment.mic.is_some()),
        has_system_audio: recordings
            .segments
            .iter()
            .any(|segment| segment.system_audio.is_some()),
        has_stereo_mic: recordings
            .segments
            .iter()
            .any(|segment| segment.mic.as_ref().is_some_and(|mic| mic.channels == 2)),
        recording_clips: recordings.segments.len(),
        recorded_fps: match studio.as_ref() {
            StudioRecordingMeta::SingleSegment { segment } => vec![(
                segment.display.fps,
                segment.camera.as_ref().map(|camera| camera.fps),
            )],
            StudioRecordingMeta::MultipleSegments { inner } => inner
                .segments
                .iter()
                .map(|segment| {
                    (
                        segment.display.fps,
                        segment.camera.as_ref().map(|camera| camera.fps),
                    )
                })
                .collect(),
        },
    })
}

/// The amount drawn and generated zooms start at: the Default zoom amount
/// setting, falling back to the default for the project's auto zoom rules.
fn new_zoom_amount(auto_zoom_version: u32) -> f64 {
    f64::from(crate::store::GeneralSettings::load().zoom_amount_for(auto_zoom_version))
}

fn load_recording_clicks(
    project_path: &std::path::Path,
) -> Vec<Vec<cap_project::CursorClickEvent>> {
    let Ok(meta) = RecordingMeta::load_for_project(project_path) else {
        return Vec::new();
    };
    let RecordingMetaInner::Studio(studio) = &meta.inner else {
        return Vec::new();
    };
    let load = |cursor: Option<PathBuf>| {
        cursor
            .and_then(|cursor| cap_project::CursorEvents::load_clicks_from_file(&cursor).ok())
            .unwrap_or_default()
    };
    match &**studio {
        StudioRecordingMeta::SingleSegment { segment } => {
            vec![load(
                segment.cursor.as_ref().map(|cursor| meta.path(cursor)),
            )]
        }
        StudioRecordingMeta::MultipleSegments { inner } => inner
            .segments
            .iter()
            .map(|segment| load(segment.cursor.as_ref().map(|cursor| meta.path(cursor))))
            .collect(),
    }
}

fn has_recorded_cursor_data(meta: &RecordingMeta, studio: &StudioRecordingMeta) -> bool {
    match studio {
        StudioRecordingMeta::SingleSegment { segment } => segment
            .cursor
            .as_ref()
            .is_some_and(|cursor| meta.path(cursor).exists()),
        StudioRecordingMeta::MultipleSegments { inner } => inner.segments.iter().any(|segment| {
            segment
                .cursor
                .as_ref()
                .is_some_and(|cursor| meta.path(cursor).exists())
        }),
    }
}

/// The family the recording's own cursor shapes belong to.
///
/// Keyed by cursor id so the answer does not depend on `HashMap` iteration
/// order: a bundle whose shapes span two families would otherwise pick a
/// different card between two opens of the same recording.
fn recorded_cursor_family(studio: &StudioRecordingMeta) -> Option<CursorFamily> {
    let StudioRecordingMeta::MultipleSegments { inner } = studio else {
        return None;
    };
    let Cursors::Correct(cursors) = &inner.cursors else {
        return None;
    };
    let mut ids: Vec<_> = cursors.keys().collect();
    ids.sort();
    ids.into_iter()
        .find_map(|id| cursors.get(id).and_then(|cursor| cursor.shape))
        .map(|shape| shape.family())
}

/// One rendered frame, lifted into gpui's sprite atlas.
///
/// Two conversions, both mandatory:
///
/// * **un-padding.** `RenderedFrame.data` is `padded_bytes_per_row * height`
///   bytes, where the stride is rounded up to wgpu's 256-byte
///   `COPY_BYTES_PER_ROW_ALIGNMENT` -- 1080x702 arrives as 4352 bytes per row,
///   not 4320. Feeding the padded buffer to `from_raw` gives a sheared image.
/// * **RGBA -> BGRA.** The render target is `Rgba8Unorm`
///   (`frame_pipeline.rs:809-827`) and gpui's atlas expects BGRA, the same
///   swap `library::decode_thumbnail` does after decoding a thumbnail.
pub fn frame_image(frame: &RenderedFrame) -> Option<Arc<RenderImage>> {
    let tight = cap_gpui_kernels::frame::unpad_rgba_to_bgra(
        &frame.data,
        frame.width as usize,
        frame.padded_bytes_per_row as usize,
        frame.height as usize,
    )?;
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, tight)?;
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(buffer)
    ])))
}

#[derive(Clone)]
pub(crate) enum EditorPreviewFrame {
    Image(Arc<RenderImage>),
    #[cfg(not(target_os = "macos"))]
    Stream(gpui::StreamingImage),
    #[cfg(target_os = "macos")]
    Surface(CVPixelBuffer),
}

/// What the frame pump hands the window.
pub(crate) enum ArrivingFrame {
    Ready(EditorPreviewFrame),
    /// Readback rows as the renderer produced them. They reach the preview
    /// texture only once the window accepts the frame, so a frame it turns
    /// away is never painted.
    #[cfg(not(target_os = "macos"))]
    Rgba(RenderedFrame),
}

/// Whether the preview goes up as one image per frame rather than through
/// the streamed texture: on Windows drawing on the CPU (WARP), where the
/// streamed preview played slower than the image path. Linux on llvmpipe
/// measured no difference and keeps the stream.
#[cfg(not(target_os = "macos"))]
pub(crate) fn preview_as_image(specs: Option<gpui::GpuSpecs>) -> bool {
    cfg!(target_os = "windows")
        && specs.is_some_and(|specs| crate::onboarding_window::draws_on_cpu(&specs))
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn frame_can_stream(frame: &RenderedFrame) -> bool {
    let stride = frame.padded_bytes_per_row as usize;
    let Some(row_bytes) = (frame.width as usize).checked_mul(4) else {
        return false;
    };
    frame.width > 0
        && frame.height > 0
        && i32::try_from(frame.width).is_ok()
        && i32::try_from(frame.height).is_ok()
        && stride >= row_bytes
        && stride.is_multiple_of(4)
        && stride
            .checked_mul(frame.height as usize)
            .is_some_and(|bytes| frame.data.len() >= bytes)
}

#[cfg(not(target_os = "macos"))]
fn stream_frame(stream: &gpui::StreamingImage, frame: RenderedFrame) -> bool {
    let size = gpui::size(
        gpui::DevicePixels(frame.width as i32),
        gpui::DevicePixels(frame.height as i32),
    );
    let stride = frame.padded_bytes_per_row as usize;
    let streamed = match Arc::try_unwrap(frame.data) {
        Ok(rows) => stream.set_frame(size, stride, rows).map(drop),
        Err(rows) => stream.copy_frame(size, stride, &rows),
    };
    if let Err(error) = &streamed {
        tracing::warn!(%error, "a rendered frame could not be streamed to the preview");
    }
    streamed.is_ok()
}

impl EditorPreviewFrame {
    pub(crate) fn paint(&self, bounds: gpui::Bounds<Pixels>, radius: Pixels, window: &mut Window) {
        let corners = gpui::Corners::all(radius);
        match self {
            Self::Image(image) => {
                let _ = window.paint_image(bounds, corners, Arc::clone(image), 0, false);
            }
            #[cfg(not(target_os = "macos"))]
            Self::Stream(stream) => {
                let _ = window.paint_streaming_image(bounds, corners, stream, false);
            }
            #[cfg(target_os = "macos")]
            Self::Surface(surface) => {
                window.paint_surface_fitted(bounds, bounds, corners, surface.clone())
            }
        }
    }
}

/// The stage's rounded preview: radius and the hairline ring around it.
const PREVIEW_RADIUS: f32 = 6.;

/// The breathing room between the fitted frame and the card. [`letterbox`] --
/// which the crop dialog shares -- already eats `PLAYER_CANVAS_PADDING`, so the
/// stage only has to inset the remainder before fitting.
const PLAYER_STAGE_PADDING: f32 = 16.;
const STAGE_INSET: f32 = PLAYER_STAGE_PADDING - PLAYER_CANVAS_PADDING;

/// How long a paused preview has to sit still before it is redrawn at the
/// canvas's device-pixel size. Scrubs and slider drags deliver a frame every
/// 16 to 60 ms, so they stay on the cheaper interactive size.
const SHARP_PREVIEW_IDLE: Duration = Duration::from_millis(150);
/// A pause stops the engine on the transport task, and the preview renderer
/// ignores paused requests until it has.
const SHARP_PREVIEW_ENGINE_WAIT: Duration = Duration::from_millis(500);
const SHARP_PREVIEW_ENGINE_POLL: Duration = Duration::from_millis(10);

type PreviewRequests = tokio::sync::watch::Receiver<Option<(u32, u32, XY<u32>)>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SharpPreview {
    Scheduled,
    Playing,
    ChosenQuality,
    Handoff,
    NoEngine,
    NoCanvas,
    AlreadySharp,
}

pub(crate) type PreviewCanvasPx = Rc<std::cell::Cell<Option<[u32; 2]>>>;

#[derive(Default)]
pub(crate) struct PreviewPaints {
    painted: std::cell::Cell<u64>,
    waiting: std::cell::Cell<bool>,
}

/// The playback frame that waits for the one before it to be painted.
///
/// The engine's frame clock and the display's refresh are not in step, so
/// with their phases close two frames can reach the window inside one
/// refresh and none inside the next: the first was replaced unseen and the
/// second stayed up for two refreshes, for as long as the phases stayed
/// close. Showing the newer one only after the older is painted puts each on
/// its own refresh, one refresh later than it would have been shown.
///
/// A lone collision (the first frames of a playback) is left as it was, the
/// older frame replaced, so playback whose frames arrive apart is never
/// delayed. Only a second collision within [`COLLISION_WINDOW`] frames, a
/// second of playback, starts the waiting. At most one frame waits, frames
/// are never reordered, and a third arrival shows the waiting one at once,
/// so the picture is never more than one frame behind.
struct WaitingFrame<T> {
    waiting: Option<T>,
    since_collision: u32,
}

const COLLISION_WINDOW: u32 = 60;

impl<T> Default for WaitingFrame<T> {
    fn default() -> Self {
        Self {
            waiting: None,
            since_collision: u32::MAX,
        }
    }
}

impl<T> WaitingFrame<T> {
    fn arrive(&mut self, frame: T, may_wait: bool, previous_unpainted: bool) -> [Option<T>; 2] {
        let earlier = self.waiting.take();
        if !may_wait {
            self.since_collision = u32::MAX;
            return [earlier, Some(frame)];
        }
        let collided = previous_unpainted || earlier.is_some();
        let repeated = earlier.is_some() || self.since_collision < COLLISION_WINDOW;
        self.since_collision = if collided {
            0
        } else {
            self.since_collision.saturating_add(1)
        };
        if collided && repeated {
            self.waiting = Some(frame);
            [earlier, None]
        } else {
            [earlier, Some(frame)]
        }
    }

    fn take(&mut self) -> Option<T> {
        self.waiting.take()
    }

    fn is_some(&self) -> bool {
        self.waiting.is_some()
    }
}

struct PreviewFrameView {
    frame: Option<EditorPreviewFrame>,
    frame_size: (f32, f32),
    frame_rect: crate::editor_canvas::CanvasRect,
    canvas_px: PreviewCanvasPx,
    paints: Rc<PreviewPaints>,
    editor: WeakEntity<EditorWindow>,
    stats: Option<Arc<PumpStats>>,
    frame_sequence: u64,
    frame_number: u32,
    /// The stage's lift under the preview. A canvas paints raw quads, so the
    /// shadow cannot come from a style and is carried here instead.
    shadow: Vec<gpui::BoxShadow>,
}

impl PreviewFrameView {
    fn new(
        frame_rect: crate::editor_canvas::CanvasRect,
        canvas_px: PreviewCanvasPx,
        paints: Rc<PreviewPaints>,
        editor: WeakEntity<EditorWindow>,
    ) -> Self {
        Self {
            frame: None,
            frame_size: (1920., 1080.),
            frame_rect,
            canvas_px,
            paints,
            editor,
            stats: None,
            frame_sequence: 0,
            frame_number: 0,
            shadow: crate::theme::preview_shadow(),
        }
    }

    fn set_frame(
        &mut self,
        frame: EditorPreviewFrame,
        frame_number: u32,
        frame_size: (f32, f32),
        stats: Option<Arc<PumpStats>>,
        cx: &mut Context<Self>,
    ) -> Option<EditorPreviewFrame> {
        self.frame_size = frame_size;
        self.stats = stats;
        self.frame_sequence = self.frame_sequence.wrapping_add(1);
        self.frame_number = frame_number;
        crate::editor_latency::mark(
            crate::editor_latency::Stage::Arrived,
            frame_number,
            self.frame_sequence,
        );
        crate::editor_latency::sized(
            self.frame_sequence,
            [frame_size.0 as u32, frame_size.1 as u32],
        );
        let previous = self.frame.replace(frame);
        cx.notify();
        previous
    }
}

impl Render for PreviewFrameView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(frame) = self.frame.clone() else {
            return div().size_full().into_any_element();
        };
        let frame_size = self.frame_size;
        let frame_rect = self.frame_rect.clone();
        let canvas_px = self.canvas_px.clone();
        let paints = self.paints.clone();
        let editor = self.editor.clone();
        let painted = self.stats.clone();
        let frame_sequence = self.frame_sequence;
        let frame_number = self.frame_number;
        let shadow = self.shadow.clone();

        gpui::canvas(
            |bounds, _window, _cx| bounds,
            move |_, bounds, window, cx| {
                let container_width: f32 = bounds.size.width.into();
                let container_height: f32 = bounds.size.height.into();
                let (width, height) = letterbox(
                    (
                        (container_width - STAGE_INSET * 2.).max(0.),
                        (container_height - STAGE_INSET * 2.).max(0.),
                    ),
                    frame_size,
                );
                let fitted = gpui::Bounds {
                    origin: gpui::point(
                        bounds.origin.x + px((container_width - width) / 2.),
                        bounds.origin.y + px((container_height - height) / 2.),
                    ),
                    size: gpui::size(px(width), px(height)),
                };
                frame_rect.set(Some(crate::editor_canvas::PlayerFrame {
                    container: bounds,
                    frame: fitted,
                }));
                let scale = window.scale_factor() * crate::editor_latency::backing_scale();
                let device = [
                    (width * scale).round() as u32,
                    (height * scale).round() as u32,
                ];
                if canvas_px.replace(Some(device)) != Some(device) {
                    let editor = editor.clone();
                    cx.defer(move |cx| {
                        let _ = editor.update(cx, |editor, cx| {
                            editor.schedule_sharp_preview(SHARP_PREVIEW_IDLE, cx);
                        });
                    });
                }
                let radius = px(PREVIEW_RADIUS);
                window.paint_drop_shadows(fitted, gpui::Corners::all(radius), &shadow);
                window.paint_quad(gpui::fill(fitted, gpui::black()).corner_radii(radius));
                frame.paint(fitted, radius, window);
                window.paint_quad(gpui::quad(
                    fitted,
                    gpui::Corners::all(radius),
                    gpui::transparent_black(),
                    gpui::Edges::all(px(1.)),
                    gpui::hsla(0., 0., 0., 0.12),
                    gpui::BorderStyle::Solid,
                ));
                if let Some(stats) = &painted {
                    stats.record_paint(frame_sequence);
                }
                crate::editor_latency::mark(
                    crate::editor_latency::Stage::Painted,
                    frame_number,
                    frame_sequence,
                );
                paints.painted.set(frame_sequence);
                if paints.waiting.get() {
                    let editor = editor.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = editor.update(cx, |editor, cx| {
                            editor.show_waiting_frame(window, cx);
                        });
                    });
                }
            },
        )
        .size_full()
        .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum EditorSection {
    Header,
    Toolbar,
    Transport,
    Sidebar,
    SidebarRail,
    Timeline,
    TimelineOverlay,
    Transcript,
    PanelSwitcher,
    BlankStart,
}

pub(crate) struct EditorSectionView {
    editor: WeakEntity<EditorWindow>,
    section: EditorSection,
    _editor_subscription: Subscription,
}

impl EditorSectionView {
    fn new(editor: &Entity<EditorWindow>, section: EditorSection, cx: &mut Context<Self>) -> Self {
        let editor_subscription = cx.observe(editor, |_, _, cx| cx.notify());
        Self {
            editor: editor.downgrade(),
            section,
            _editor_subscription: editor_subscription,
        }
    }
}

impl Render for EditorSectionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.editor.upgrade() else {
            return div().into_any_element();
        };
        editor.update(cx, |editor, cx| {
            match self.section {
                EditorSection::Header => editor.render_header(window, cx).into_any_element(),
                EditorSection::Toolbar => {
                    editor.render_player_toolbar(window, cx).into_any_element()
                }
                EditorSection::Transport => editor.render_transport(window, cx).into_any_element(),
                // The panel's Clips tab draws in the config sidebar's place; the
                // config sidebar's state is kept, not destroyed.
                EditorSection::Sidebar => {
                    if !editor.visual_ready() {
                        return editor.render_preparing_sidebar(!matches!(
                            editor.state,
                            LoadState::Failed(_)
                        ));
                    }
                    let sidebar = if editor.clips.open {
                        editor.render_clips_panel(cx).into_any_element()
                    } else {
                        editor.with_style_controls(|editor| {
                            editor.render_sidebar(cx).into_any_element()
                        })
                    };
                    // The placeholder still covers the rail, which draws above
                    // this section.
                    let rail = if editor.sidebar_rail_shown() {
                        SIDEBAR_TAB_BAR_HEIGHT
                    } else {
                        0.
                    };
                    loading::reveal_from(
                        "editor-sidebar-ready",
                        sidebar,
                        editor.render_preparing_sidebar(false),
                        rail,
                    )
                }
                EditorSection::SidebarRail => {
                    if editor.sidebar_rail_shown() {
                        div()
                            .size_full()
                            .child(editor.render_sidebar_rail(cx))
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    }
                }
                EditorSection::Transcript => editor.render_transcript(window, cx),
                EditorSection::PanelSwitcher => editor.render_panel_switcher(cx).into_any_element(),
                EditorSection::BlankStart => editor.render_blank_start(window, cx),
                EditorSection::Timeline => {
                    let viewport_width: f32 = window.viewport_size().width.into();
                    let viewport_height: f32 = window.viewport_size().height.into();
                    editor
                        .render_timeline(viewport_width, viewport_height, cx)
                        .into_any_element()
                }
                EditorSection::TimelineOverlay => {
                    let viewport_width: f32 = window.viewport_size().width.into();
                    editor.render_timeline_overlay(viewport_width, cx)
                }
            }
        })
    }
}

pub struct EditorFrame {
    pub(crate) frame: ArrivingFrame,
    pub layout: FrameLayout,
    /// `RenderedFrame.frame_number` -- which frame this picture actually is.
    /// Logged at debug so a seek can be checked against what it asked for.
    pub number: u32,
}

// ---------------------------------------------------------------------------
// Instrumentation
// ---------------------------------------------------------------------------

/// Counters along the frame pump, so a playback run can be *measured* rather
/// than eyeballed. Every stage between the renderer and the screen gets one,
/// because "playback is slow" has four different answers and they need
/// separating:
///
/// * `rendered` -- `frame_cb` invocations, i.e. frames the editor's renderer
///   actually produced. Compare with the engine's own `Playback stats`
///   `total_rendered` to see what the renderer's latest-wins drain discarded.
/// * `dropped` -- frames the pump's bounded channel refused because the UI was
///   behind.
/// * `presented` -- frames delivered to [`EditorWindow::frame_arrived`],
///   which can be replaced by another frame before the next canvas paint.
/// * `painted_frames` -- distinct delivered frames submitted by the canvas.
///   This excludes repeat paints but does not prove physical display scanout.
/// * `painted` -- *paints* of the preview canvas, not frames. The window also
///   repaints for the clock and the playhead, so this runs ahead of
///   `presented` (~1.65x during playback) and must never be reported as fps.
///   It is here to show the invalidation cost, and because a `painted` that
///   fell *below* `presented` would mean gpui was coalescing frames away.
/// * `convert_nanos` / `convert_samples` -- the cost of [`frame_image`], which
///   is the CPU-vs-zero-copy decision's evidence.
#[derive(Default, Debug)]
pub struct PumpStats {
    pub rendered: AtomicU64,
    pub dropped: AtomicU64,
    pub presented: AtomicU64,
    pub painted: AtomicU64,
    pub painted_frames: AtomicU64,
    last_painted_sequence: AtomicU64,
    pub convert_nanos: AtomicU64,
    pub convert_samples: AtomicU64,
}

/// A read of every counter at one instant. Deltas between two of these are
/// what a run reports; the counters themselves are cumulative for the window's
/// whole life.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsSnapshot {
    pub rendered: u64,
    pub dropped: u64,
    pub presented: u64,
    pub painted: u64,
    pub painted_frames: u64,
    pub convert_nanos: u64,
    pub convert_samples: u64,
}

impl PumpStats {
    fn record_paint(&self, frame_sequence: u64) {
        self.painted.fetch_add(1, Ordering::Relaxed);
        if self
            .last_painted_sequence
            .swap(frame_sequence, Ordering::Relaxed)
            != frame_sequence
        {
            self.painted_frames.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            rendered: self.rendered.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            presented: self.presented.load(Ordering::Relaxed),
            painted: self.painted.load(Ordering::Relaxed),
            painted_frames: self.painted_frames.load(Ordering::Relaxed),
            convert_nanos: self.convert_nanos.load(Ordering::Relaxed),
            convert_samples: self.convert_samples.load(Ordering::Relaxed),
        }
    }
}

impl StatsSnapshot {
    pub fn since(self, before: StatsSnapshot) -> StatsSnapshot {
        StatsSnapshot {
            rendered: self.rendered.saturating_sub(before.rendered),
            dropped: self.dropped.saturating_sub(before.dropped),
            presented: self.presented.saturating_sub(before.presented),
            painted: self.painted.saturating_sub(before.painted),
            painted_frames: self.painted_frames.saturating_sub(before.painted_frames),
            convert_nanos: self.convert_nanos.saturating_sub(before.convert_nanos),
            convert_samples: self.convert_samples.saturating_sub(before.convert_samples),
        }
    }

    /// Average `frame_image` cost, in microseconds.
    pub fn convert_micros(self) -> f64 {
        if self.convert_samples == 0 {
            return 0.0;
        }
        self.convert_nanos as f64 / self.convert_samples as f64 / 1000.0
    }

    /// The one line the perf gate asks for, plus the stage breakdown that says
    /// *where* a shortfall happened.
    ///
    /// `fps` is **delivered** frames per second -- distinct pictures that
    /// reached the window, including frames replaced before painting.
    /// `paint_submitted_fps` counts distinct frames the canvas painted.
    /// `paints` is deliberately separate and is *not* a
    /// frame rate: the window also repaints for the playhead and the clock, so
    /// it runs ahead of the frame count and would flatter the number.
    pub fn report(self, seconds: f64) -> String {
        let seconds = seconds.max(0.001);
        format!(
            "playback fps={:.1} frames={} dropped={} (rendered={} rendered_fps={:.1} paints={} \
             convert_avg={:.0}us over {:.2}s painted_frames={} paint_submitted_fps={:.1})",
            self.presented as f64 / seconds,
            self.presented,
            self.dropped,
            self.rendered,
            self.rendered as f64 / seconds,
            self.painted,
            self.convert_micros(),
            seconds,
            self.painted_frames,
            self.painted_frames as f64 / seconds,
        )
    }
}

// ---------------------------------------------------------------------------
// The playhead signal
// ---------------------------------------------------------------------------

/// `on_state_change` is a `Fn + Send + Sync` the instance calls from whichever
/// thread moved the playhead -- the `cap-playback` OS thread during playback,
/// a tokio worker on a seek. It may never touch a gpui `Context`, so it does
/// the only two things that are safe from a foreign thread: store the position
/// and poke a bounded channel.
///
/// The channel holds one token, not one message per event: playhead updates
/// are latest-wins, and at 60 Hz a queue would only ever describe the past.
/// The drain reads the atomic, so no update is ever *lost* -- only coalesced.
pub struct PlayheadSignal {
    position: AtomicU32,
    wake: flume::Sender<()>,
}

impl PlayheadSignal {
    pub fn new() -> (Arc<Self>, flume::Receiver<()>) {
        let (wake, rx) = flume::bounded(1);
        (
            Arc::new(Self {
                position: AtomicU32::new(0),
                wake,
            }),
            rx,
        )
    }

    pub fn position(&self) -> u32 {
        self.position.load(Ordering::Relaxed)
    }
}

/// The `on_state_change` E1 left as `|_state| {}`.
pub fn make_state_callback(
    signal: Arc<PlayheadSignal>,
) -> impl Fn(&EditorState) + Send + Sync + 'static {
    move |state: &EditorState| {
        signal
            .position
            .store(state.playhead_position, Ordering::Relaxed);
        let _ = signal.wake.try_send(());
    }
}

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// The transport as a *desired state* rather than a command stream.
///
/// Every UI action writes this and pokes the driver; the driver applies the
/// difference between it and what the engine is actually doing. Latest-wins
/// state cannot queue up a backlog of stale positions, which is the property
/// the source built by hand with `beginRulerScrub`'s
/// `seekInFlight`/`seekQueued` (`Timeline/index.tsx:890-909`). Where the
/// source then pays a stop/seek/restart round trip per applied seek
/// (`Timeline/index.tsx:829-853`), the driver seeks the running engine in
/// place (`PlaybackHandle::seek`) and restarts only when the engine is not
/// running.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Desired {
    pub playing: bool,
    audio_enabled: bool,
    /// The frame the *last* seek asked for, with a generation so that seeking
    /// to the frame you are already on still re-applies.
    pub seek: Option<u32>,
    pub seek_gen: u64,
    pub resolution: XY<u32>,
}

impl Default for Desired {
    fn default() -> Self {
        Self {
            playing: false,
            audio_enabled: true,
            seek: None,
            seek_gen: 0,
            resolution: default_preview_resolution(),
        }
    }
}

/// The UI half. Cheap to clone, safe to call from the main thread: writing it
/// takes an uncontended `Mutex` and a `try_send` on a one-slot channel.
#[derive(Clone)]
pub struct TransportHandle {
    desired: Arc<Mutex<Desired>>,
    wake: flume::Sender<()>,
}

/// The driver half, handed to [`run_transport`] on the tokio runtime.
///
/// `engine_stopped` is the driver's one message back to the window: the
/// engine went away on its own -- end of timeline, warmup abort, error --
/// while the desired state still said playing. The UI answers by running its
/// ordinary pause path, so `Desired` stays written by the UI alone and the
/// driver never mutates it.
pub struct TransportDriver {
    desired: Arc<Mutex<Desired>>,
    wake: flume::Receiver<()>,
    engine_stopped: flume::Sender<()>,
}

pub fn transport() -> (TransportHandle, TransportDriver, flume::Receiver<()>) {
    let desired = Arc::new(Mutex::new(Desired::default()));
    let (tx, rx) = flume::bounded(1);
    let (stopped_tx, stopped_rx) = flume::bounded(1);
    (
        TransportHandle {
            desired: desired.clone(),
            wake: tx,
        },
        TransportDriver {
            desired,
            wake: rx,
            engine_stopped: stopped_tx,
        },
        stopped_rx,
    )
}

impl TransportHandle {
    fn modify(&self, change: impl FnOnce(&mut Desired)) {
        {
            let mut desired = self
                .desired
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            change(&mut desired);
        }
        // A full channel means the driver has not read the previous poke yet,
        // and it will read the *latest* state when it does -- so dropping this
        // one loses nothing.
        let _ = self.wake.try_send(());
    }

    /// `seekTo(frame)` then `startPlayback(FPS, previewResolutionBase())` --
    /// the shape every play in `handlePlayPauseClick` takes
    /// (`Player.tsx:212-233`).
    pub fn set_resolution(&self, resolution: XY<u32>) {
        self.modify(|desired| desired.resolution = resolution);
    }

    #[cfg(test)]
    pub fn play_from(&self, frame: u32) {
        self.play_from_with_audio(frame, true);
    }

    fn play_from_with_audio(&self, frame: u32, audio_enabled: bool) {
        self.modify(|desired| {
            desired.audio_enabled = audio_enabled;
            desired.playing = true;
            desired.seek = Some(frame);
            desired.seek_gen += 1;
        });
    }

    /// `stopPlayback()`: `state.playback_task.take().map(|h| h.stop())`.
    pub fn pause(&self) {
        self.modify(|desired| desired.playing = false);
    }

    /// A paused seek: move `playhead_position` *and* push `preview_tx`, which
    /// is the only thing that produces a picture.
    pub fn seek(&self, frame: u32) {
        self.modify(|desired| {
            desired.seek = Some(frame);
            desired.seek_gen += 1;
        });
    }
}

/// Apply the desired transport state to the instance, forever.
///
/// Runs on the tokio runtime because every call here locks
/// `instance.state` -- `start_playback` also decodes the project's music
/// tracks before it can begin. None of it may happen on the UI thread.
pub async fn run_transport(instance: Arc<EditorInstance>, driver: TransportDriver) {
    let fps = EDITOR_PREVIEW_FPS;
    let mut applied_playing = false;
    let mut applied_audio = true;
    let mut applied_gen = 0u64;
    // The engine's own liveness, epoch-guarded inside `EditorInstance` so a
    // deliberate stop/start transition can never masquerade as a death.
    let mut active_rx = instance.playback_watch();
    active_rx.mark_unchanged();

    loop {
        tokio::select! {
            wake = driver.wake.recv_async() => {
                if wake.is_err() {
                    break;
                }
            }
            changed = active_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let active = *active_rx.borrow_and_update();
                if active && instance.preparing_adoption().is_some() {
                    applied_playing = true;
                }
                // A false while this driver believes it is playing is an
                // engine-initiated stop: the driver marks the engine gone and
                // tells the window, which answers through its ordinary pause
                // path (so `Desired` remains UI-owned). A deliberate stop
                // below flips `applied_playing` first, so it never lands here.
                if !active && applied_playing {
                    tracing::debug!("engine stopped without a pause request");
                    applied_playing = false;
                    let _ = driver.engine_stopped.try_send(());
                    let resolution = driver
                        .desired
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .resolution;
                    let instance = instance.clone();
                    tokio::spawn(async move {
                        rerender_paused_frame_enhanced(&instance, resolution).await;
                    });
                }
                continue;
            }
        }

        let want = *driver
            .desired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let seeking = want.seek_gen != applied_gen;

        // A pause stops the engine outright. A seek no longer does: the
        // engine holds a live-seek input (`PlaybackHandle::seek`), so
        // scrubbing during playback re-anchors the running engine in place
        // instead of paying stop/warmup/audio-attach per tick -- the round
        // trip the source pays in `seekPlayheadTo`
        // (`Timeline/index.tsx:829-853`).
        if applied_playing && (!want.playing || applied_audio != want.audio_enabled) {
            applied_playing = false;
            let handle = {
                let mut state = instance.state.lock().await;
                state.playback_task.take()
            };
            if let Some(handle) = handle {
                handle.stop();
            }
            if !seeking {
                let instance = instance.clone();
                let resolution = want.resolution;
                tokio::spawn(async move {
                    rerender_paused_frame_enhanced(&instance, resolution).await;
                });
            }
        }

        if seeking {
            applied_gen = want.seek_gen;
            if let Some(frame) = want.seek {
                if want.playing && applied_playing {
                    if !instance.seek_playback(frame).await {
                        // The engine died between the UI's write and this
                        // apply. Clean up the dead handle and fall through to
                        // the restart below, which begins from this playhead.
                        applied_playing = false;
                        let handle = {
                            let mut state = instance.state.lock().await;
                            state.playback_task.take()
                        };
                        if let Some(handle) = handle {
                            handle.stop();
                        }
                        instance
                            .modify_and_emit_state(|state| state.playhead_position = frame)
                            .await;
                    }
                } else {
                    // `seek_to` (`lib.rs:4230`) -- moves the playhead the next
                    // `start_playback` will begin from, and renders nothing.
                    instance
                        .modify_and_emit_state(|state| state.playhead_position = frame)
                        .await;
                    if !want.playing {
                        // The repaint half, which `seek_to` does not do: the
                        // frontend emits `RenderFrameEvent` and Rust forwards
                        // it into `preview_tx` (`lib.rs:3009-3014,
                        // 6603-6614`).
                        request_frame(&instance, frame, want.resolution);
                    }
                }
            }
        }

        if want.playing && !applied_playing {
            match instance
                .start_playback_with_audio(fps, want.resolution, None, want.audio_enabled)
                .await
            {
                Ok(_) => {
                    applied_playing = true;
                    applied_audio = want.audio_enabled;
                }
                Err(error) => {
                    tracing::warn!(?error, "Editor playback could not start");
                    applied_playing = false;
                    let _ = driver.engine_stopped.try_send(());
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

enum LoadState {
    /// `<Suspense fallback={<EditorSkeleton/>}>` plus the spinner at
    /// `Editor.tsx:216-217`; here, the same message the skeleton implies.
    Loading,
    Ready(Box<ProjectSummary>),
    /// `EditorErrorScreen` (`Editor.tsx:234-241, 282-289`).
    Failed(String),
}

/// A press or drag on the timeline.
///
/// The two are separate because the source's are: the ruler's own hit surface
/// scrubs continuously from the mousedown onwards (`beginRulerScrub`,
/// `Timeline/index.tsx:873-957`), while a press anywhere else in the timeline
/// seeks **once, on release, to the press position** -- `handleUpdatePlayhead`
/// is registered on mouseup but closes over the mousedown event
/// (`Timeline/index.tsx:1155-1169`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Scrub {
    Ruler,
    Press { time: f64, x: f32, y: f32 },
    Range { anchor: f64, anchor_y: Option<f32> },
}

/// The narrowest an audio fade's double-click target gets, so a short fade
/// can still be reset.
const FADE_RESET_MIN_PX: f64 = 8.;

/// `PROJECT_SAVE_DEBOUNCE_MS` (`ED/context.ts:185`).
const PROJECT_SAVE_DEBOUNCE: Duration = Duration::from_millis(250);

/// Which edge -- or the whole box -- a live drag is moving.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DragKind {
    /// `SegmentContent`'s drag: the whole segment slides between its
    /// neighbours (`TL/MaskTrack.tsx:445-479`).
    Move {
        start: f64,
        end: f64,
        bounds: DragBounds,
    },
    /// `SegmentHandle position="start"`.
    TrimStart {
        start: f64,
        bounds: DragBounds,
    },
    /// `SegmentHandle position="end"`.
    TrimEnd {
        end: f64,
        bounds: DragBounds,
    },
    /// The clip track's own handles, which move a *recording*-domain edge
    /// scaled by the clip's timescale (`TL/ClipTrack.tsx:1134-1230`).
    ClipTrimStart {
        start: f64,
    },
    ClipTrimEnd {
        end: f64,
    },
    ClipBody(clip_reorder::ClipBody),
    TransitionDuration {
        index: usize,
        initial: f64,
        grow: f64,
        kind: cap_project::ClipTransitionType,
    },
    /// `TL/ZoomTrack.tsx:188-295`: a press on bare zoom track, which becomes a
    /// segment either on the first move (dragged to length) or on release
    /// (the default one-`minDuration` box).
    CreateZoom {
        base_start: f64,
        base_end: f64,
        max: f64,
        min_duration: f64,
        created: Option<usize>,
    },
}

/// `kind` with its bounds narrowed so the segment stays inside `window` (a
/// tied caption's clip piece): a handle stops at the window's edge and a move
/// slides up to it, snapping as at any other limit.
fn keep_drag_in_window(kind: DragKind, window: (f64, f64)) -> DragKind {
    match kind {
        DragKind::TrimStart { start, bounds } => DragKind::TrimStart {
            start,
            bounds: edits::window_trim_start_bounds(window, bounds),
        },
        DragKind::TrimEnd { end, bounds } => DragKind::TrimEnd {
            end,
            bounds: edits::window_trim_end_bounds(window, bounds),
        },
        DragKind::Move { start, end, bounds } => DragKind::Move {
            start,
            end,
            bounds: edits::window_move_bounds(window, (start, end), bounds),
        },
        other => other,
    }
}

/// One live pointer drag on a segment.
///
/// `createMouseDownDrag` (`TL/ZoomTrack.tsx:401-513` and its seven siblings) is
/// the shape: a press arms the drag, the *second* pointer position more than
/// 2px away promotes it to a move, and a release that never promoted is a
/// selection instead. `initialMouseX` is captured at promotion, not at the
/// press, so the first two pixels are a genuine dead zone.
#[derive(Clone, Copy, Debug)]
struct Drag {
    track: TrackKind,
    index: usize,
    kind: DragKind,
    down_x: f32,
    /// `initialMouseX` -- `None` until the drag promotes.
    origin_x: Option<f32>,
    moved: bool,
    /// The promotion threshold in pixels. 2 on every track that goes through
    /// `createMouseDownDrag` (`ZoomTrack.tsx:485`); 0 on the clip's handles,
    /// which bind `update` straight to `mousemove` and measure from the press.
    threshold: f32,
    /// Whether a release without movement selects. The clip's handles do not
    /// (their press never reaches `selectClip`).
    selects_on_click: bool,
    shift: bool,
    multi: bool,
    /// The time the press landed on, for the `handleUpdatePlayhead` a
    /// selection carries with it (`TL/ZoomTrack.tsx:478`).
    press_time: f64,
    /// Whether this drag took `projectHistory.pause()` and owes a resume.
    paused: bool,
}

#[derive(Clone, Copy, Debug)]
struct LaneReorder {
    source: TrackRow,
    target_index: usize,
    down_x: f32,
    down_y: f32,
    pointer_x: f32,
    pointer_y: f32,
    dragging: bool,
    paused: bool,
    autoscroll_pending: bool,
}

/// The recording-domain edges a clip handle is dragging, uncommitted.
#[derive(Clone, Copy, Debug)]
struct ClipDraft {
    index: usize,
    start_edge: bool,
    start: f64,
    end: f64,
}

/// One release animation: where every clip box was drawn when the pointer
/// came up, eased toward wherever the committed config puts it.
struct ClipReleaseAnim {
    from: Vec<(f64, f64)>,
    started: Instant,
    generation: u64,
}

pub struct EditorWindow {
    pub(crate) theme: Theme,
    pub(crate) project_path: PathBuf,
    state: LoadState,
    preparing_consumer: Option<crate::editor_preparing::PreparingConsumer>,
    preparing_candidate_frame: Option<u32>,
    preparing_retry_pending: bool,
    preparing_sequence: u64,
    preparing_presentation: Option<crate::editor_preparing::presentation::PreparingPresentation>,
    saving_percent: Option<u8>,
    ordinary_handoff_frame: Option<u32>,
    #[cfg(debug_assertions)]
    preparing_auto_played: bool,
    #[cfg(debug_assertions)]
    preparing_frame_presented: bool,
    preparing_seed: Option<Arc<crate::editor_preparing::presentation::PreparingTimelineSeed>>,
    pub(crate) latest_frame: Option<EditorPreviewFrame>,
    #[cfg(not(target_os = "macos"))]
    preview_stream: gpui::StreamingImage,
    preview: Entity<PreviewFrameView>,
    preview_paints: Rc<PreviewPaints>,
    waiting_frame: WaitingFrame<(std::sync::Weak<EditorInstance>, EditorFrame)>,
    preview_canvas_px: PreviewCanvasPx,
    sharp_preview: Option<gpui::Task<()>>,
    /// Subscribed when playback stops: changed once a paused request has been
    /// sent since, which is when the latest request names the frame the
    /// preview is heading to.
    paused_requests: Option<PreviewRequests>,
    header: Entity<EditorSectionView>,
    toolbar: Entity<EditorSectionView>,
    transport_controls: Entity<EditorSectionView>,
    /// What the transport bar last drew from the playhead: it shows whole
    /// seconds, so most playhead ticks leave it as it is.
    transport_drawn: Cell<Option<TransportClock>>,
    /// The last two camera pictures the Camera tab drew, oldest first.
    /// `img(path)` keeps every decode and each pick is a new file, so older
    /// ones are let go of; the one before the current stays so Undo shows it
    /// at once. All go when the editor closes.
    pub(crate) camera_pictures_drawn: RefCell<Vec<PathBuf>>,
    sidebar_view: Entity<EditorSectionView>,
    pub(crate) sidebar_rail_view: Entity<EditorSectionView>,
    /// The blank slate a new blank project opens on, a section of its own so
    /// its hover fades repaint nothing else.
    blank_start_view: Entity<EditorSectionView>,
    blank_start: blank_start::BlankStart,
    blank_panel: blank_start::BlankPanel,
    blank_drop: blank_start::BlankDrop,
    /// The ruler and the track rows. The playhead, the ghost line and the
    /// minimap draw in `timeline_overlay_view` above it, so a playhead tick
    /// or a ghost-line move leaves the rows cached.
    timeline_view: Entity<EditorSectionView>,
    timeline_overlay_view: Entity<EditorSectionView>,
    /// What the rows were last built for that no notify reaches: the viewport
    /// the follow scroll moves during playback, and the pointer time a create
    /// ghost follows.
    timeline_rows_key: Cell<Option<TimelineRowsKey>>,
    timeline_overlay_merged: Cell<Option<bool>>,
    /// The timeline view the overlay draws: the playhead runs ahead of the
    /// last engine sample while playing.
    timeline_drawn: TimelineView,
    pub(crate) frame_layout: Option<FrameLayout>,
    /// Kept alive for the window's lifetime: dropping the last `Arc` is what
    /// tears the decoders down, and `dispose()` on close does it explicitly.
    pub(crate) instance: Option<Arc<EditorInstance>>,
    #[cfg(test)]
    headless_editor: bool,
    pub(crate) audio_levels: Option<Arc<cap_rendering::AudioLevels>>,
    /// Held from the window opening until it gives up its engine, so the
    /// library refuses to delete the project from under an open editor.
    open_project: Option<crate::library::ProjectOpenInEditor>,
    focus: FocusHandle,

    // -- Transport ----------------------------------------------------------
    /// `editorState.playing`.
    pub(crate) playing: bool,
    /// `editorState.playbackTime`, in seconds.
    pub(crate) playhead: f64,
    last_playhead_redraw: Instant,
    /// Whether the current play epoch has applied at least one engine sample.
    /// Every path that (re)starts the engine clears it -- `start_playback`,
    /// and `seek_to_time` while playing, which is a stop/seek/restart round
    /// trip in the driver -- and the first sample past the epoch's start
    /// frame sets it. Until then the drawn line must not extrapolate, because
    /// `last_playhead_redraw` still dates from the previous epoch. See
    /// [`playhead_extrapolation`].
    playhead_epoch_live: bool,
    /// The frame the current epoch's engine was told to start from. The
    /// driver's own seek echo and the engine's first tick both report exactly
    /// this frame, and neither proves frames are flowing yet -- only a sample
    /// past it arms extrapolation.
    playhead_epoch_start: u32,
    /// `totalDuration()`. Taken from the instance's own timeline once it
    /// exists, because that is the number the playback engine stops at
    /// (`playback.rs:560-570`, `TimelineConfiguration::duration`).
    total: f64,
    transport: Option<TransportHandle>,
    scrub: Option<Scrub>,
    stats: Option<Arc<PumpStats>>,
    /// Wall clock and counters at the moment playback started, so a run can be
    /// reported as a rate.
    play_mark: Option<(Instant, StatsSnapshot)>,

    // -- Timeline -----------------------------------------------------------
    /// Every track the strip draws.
    pub(crate) timeline: TimelineModel,
    /// The viewport, the hover ghost and the hovered track.
    pub(crate) view: TimelineView,
    playback_follow: timeline::PlaybackFollow,
    /// `onMount`'s `checkBounds` runs once, when the timeline first has a
    /// width (`TL/index.tsx:689-703`). There is no mount hook here, so the
    /// first render that knows both the width and the duration does it.
    fitted: bool,
    restore_transform: Option<Transform>,
    /// The transport's zoom slider track rect, written by the slider's own
    /// prepaint canvas and read by the pointer maths.
    zoom_slider_track: ui::SliderTrack,
    /// A live drag on the zoom slider. Window-wide, the camera bubble's
    /// root-handler pattern -- a slider drag that leaves its 96px row keeps
    /// tracking.
    zoom_slider_drag: bool,

    // -- Editing (E4) --------------------------------------------------------
    /// The live project. Every edit mutates this, the watch channel carries it
    /// to the renderer, and the debounced save writes it. Seeded from the
    /// instance's own config once it exists -- `EditorInstance::new`
    /// synthesises a timeline for a raw bundle, so the pre-flight's is not the
    /// one being rendered.
    pub(crate) project: ProjectConfiguration,
    /// `projectHistory` (`ED/context.ts:1724`).
    pub(crate) history: ProjectHistory,
    /// `editorState.timeline.selection`.
    pub(crate) selection: Option<Selection>,
    /// `editorState.timeline.interactMode === "split"`.
    split_mode: bool,
    /// `editorState.timeline.splitPreview` -- `(time, snapped)`.
    split_preview: Option<(f64, bool)>,
    /// The segment under the pointer: `(track, lane, index)`. This is the
    /// `group-hover` the trim handles' reveal hangs off.
    hovered_segment: Option<(TrackKind, u32, usize)>,
    scene_preview_time: Option<f64>,
    /// The gutter chip under the pointer, which is what reveals the red
    /// per-track delete button (`TL/index.tsx:1516-1546`, `group/icon`).
    hovered_gutter: Option<(TrackKind, u32)>,
    /// The live segment drag, if any.
    drag: Option<Drag>,
    lane_reorder: Option<LaneReorder>,
    /// Generation guard for the 60Hz playback redraw ticker.
    playback_tick: u64,
    /// `isGeneratingAutoZoom` / `sessionDismissedGenerateZoomPrompt`
    /// (`TL/ZoomTrack.tsx:60-65`).
    generating_auto_zoom: bool,
    auto_zoom_message: Option<fn() -> &'static str>,
    /// The language the timeline model's placeholder labels were built in.
    timeline_locale: crate::i18n::Locale,
    zoom_prompt_dismissed: bool,
    hovering_generate_zoom: bool,
    pub(crate) generating_keyboard: bool,
    pub(crate) keyboard_generation_message: Option<String>,
    /// What a press on the empty keyboard lane does, and the track and
    /// settings it was worked out for.
    pub(crate) key_lane_offer: crate::editor_tabs::KeyLaneOffer,
    pub(crate) key_lane_probe: Option<Vec<u8>>,
    /// The timeline was rebuilt since the empty keyboard lane's offer was
    /// last checked.
    pub(crate) key_lane_stale: bool,
    /// A setting changed while keys were generating; generate again after.
    pub(crate) keyboard_refresh_pending: bool,
    /// The history's mark right after a key setting changed, so the keys it
    /// regenerates can join that undo step.
    pub(crate) keyboard_refresh_step: Option<usize>,
    clip_speed: Option<ClipSpeedMenu>,
    markers: markers::MarkersState,
    range: timeline_tools::RangeState,
    transition_popover: Option<TransitionPopover>,
    /// The timeline as it was when a transition drag began; every step of the
    /// drag is applied to a copy of it.
    transition_drag_base: Option<TimelineConfiguration>,
    timeline_scroll: gpui::ScrollHandle,
    minimap_drag: Option<timeline::MinimapDrag>,
    /// Magnetic edges for the live drag: playhead, clip cuts and every other
    /// segment's edges, gathered once when the drag arms.
    drag_snap_targets: snap::SnapTargets,
    /// The target the drag is currently snapped onto, for the guide line.
    drag_snap_time: Option<f64>,
    /// Blip-style ghost trim: while a clip handle drags, only this draft
    /// moves -- the config is untouched until release, so nothing downstream
    /// shuffles mid-drag and nothing rebuilds or publishes per pointer move.
    clip_draft: Option<ClipDraft>,
    /// The release animation gliding the clip boxes from the ghost layout to
    /// the committed one.
    clip_anim: Option<ClipReleaseAnim>,
    clip_anim_generation: u64,
    /// `editorInstance.recordings.segments[i].display.duration`, which the clip
    /// trim clamps read (`TL/ClipTrack.tsx:1160-1162`).
    pub(crate) clip_display_durations: Vec<f64>,
    /// `editorInstance.recordingDuration` = `recordings.duration()`.
    recording_duration: f64,
    /// `meta().hasCamera` and "more than one recording clip", the two facts
    /// outside the config that [`TimelineModel::build`] needs. Kept so the
    /// model can be rebuilt after every edit.
    has_camera: bool,
    multiple_clips: bool,
    /// `ProjectSummary::recorded_cursor_family`, kept here because the cursor
    /// tab renders long before (and independently of) the load state's box.
    pub(crate) recorded_cursor_family: Option<CursorFamily>,
    /// The debounced `project-config.json` write, and the task driving it.
    pending_save: Rc<RefCell<PendingProjectSave>>,
    save_task: Option<gpui::Task<()>>,
    /// Imported audio waveforms are re-checked after a timeline rebuild, at
    /// most one load runs at a time, and each file's last requested source
    /// range is kept so a file that never decodes is not retried every frame.
    imported_waveforms_stale: bool,
    imported_waveforms_loading: bool,
    imported_waveform_requests: HashMap<String, Vec<(usize, usize)>>,

    // -- Text fields (E5.5) ---------------------------------------------------
    /// `NameEditor` (`Header.tsx:276-330`). The value lives in
    /// `recording-meta.json`, not in `project-config.json`, so it is committed
    /// through `RecordingMeta::save_for_project` rather than through the
    /// project's own debounced write -- and, exactly as in the Tauri app, it is
    /// therefore not part of the project undo history.
    pub(crate) name_input: Entity<ui::TextInputState>,
    /// One hex field per `RgbInput` / `HexColorInput` the sidebar can show.
    /// The background tab's four exist up front; the tabs' and panels' are
    /// created on the first frame that draws them, because `TextInputState`
    /// needs a `&mut Window` and the sidebar renders from `&self`.
    pub(crate) hex_inputs: HashMap<crate::editor_sidebar::ColorTarget, Entity<ui::TextInputState>>,
    /// The colour picker popover's own hex field. One entity for the window:
    /// the popover edits one colour at a time, and its commits route through
    /// whatever `sidebar.color_target` is current.
    pub(crate) picker_hex: Entity<ui::TextInputState>,
    /// The preset create/rename dialogs' name field, shared between the two.
    preset_name_input: Entity<ui::TextInputState>,
    /// Every other text field the sidebar can show -- segment content, names,
    /// numeric boxes -- same lazy story, keyed by what it edits.
    pub(crate) fields: HashMap<crate::editor_panels::FieldKey, Entity<ui::TextInputState>>,
    /// Whether a field is currently holding a `history.pause()`, and which.
    pub(crate) field_editing: Option<crate::editor_panels::FieldKey>,
    _text_events: Vec<gpui::Subscription>,

    // -- Config sidebar (E5a) -------------------------------------------------
    /// The sidebar's own state: the tab, the background source panel, the
    /// collapsibles, the live slider drag and the colour panel. Everything it
    /// *writes* lives in `project` like every other edit.
    pub(crate) sidebar: crate::editor_sidebar::SidebarState,
    /// `generalSettings.data?.custom_cursor_capture2` -- the one shared-store
    /// setting the sidebar reads (`ConfigSidebar.tsx:5633, 6008`). The source
    /// resolves it through a `createResource` and never refetches inside the
    /// editor, so one read at open is the same behaviour.
    pub(crate) cursor_capture: bool,

    // -- Crop mode (E6) -------------------------------------------------------
    /// The open crop dialog, if any. `None` is `dialog().type !== "crop"`.
    pub(crate) crop: Option<crate::editor_crop::CropState>,
    /// `snapToRatio`, a `makePersisted` signal defaulting to `true`
    /// (`Editor.tsx:1143-1146`). It lives on the window rather than in the
    /// dialog so it survives a close, which is the closest thing to the
    /// source's `localStorage` this app has -- see the README deviation.
    pub(crate) crop_snap_to_ratio: bool,
    /// The crop box's painted rect, written from its own prepaint canvas and
    /// read by the pointer maths -- gpui has no `getBoundingClientRect`.
    pub(crate) crop_area_rect: ui::SliderTrack,

    // -- The canvas display drag (E6) -----------------------------------------
    /// The letterboxed frame rect the preview canvas last painted.
    pub(crate) player_frame_rect: crate::editor_canvas::CanvasRect,
    pub(crate) player_panel_bounds: ui::SliderTrack,
    pub(crate) player_panel_hovered: bool,
    /// `editorState.canvasSelection`.
    pub(crate) canvas_selection: Option<crate::editor_canvas::CanvasSelection>,
    /// `hovered` on `ElementBox` (`CanvasElementsOverlay.tsx:790`).
    pub(crate) hovered_canvas: Option<crate::editor_canvas::CanvasSelection>,
    /// The live display/camera drag.
    pub(crate) canvas_drag: Option<crate::editor_canvas::CanvasDrag>,
    /// `dragRects().display` -- the optimistic rect that follows the pointer
    /// at input rate while the rendered frame catches up.
    pub(crate) canvas_drag_rect: Option<crate::editor_canvas::NormRect>,
    /// `dragRects().camera`.
    pub(crate) canvas_drag_camera_rect: Option<crate::editor_canvas::NormRect>,
    pub(crate) canvas_overlay_rect: Option<crate::editor_canvas::NormRect>,
    /// `snapGuides()`.
    pub(crate) snap_guides: Vec<crate::editor_canvas::SnapGuide>,
    /// The live gesture on the Shape layer: a move, a handle drag or a draw.
    pub(crate) shape_drag: Option<crate::editor_shapes::ShapeDrag>,
    /// The shape under the pointer, by config index.
    pub(crate) shape_hover: Option<usize>,
    quick_tool: Option<quick_tools::Tool>,
    mask_drag: Option<quick_tools::MaskDrag>,
    /// The armed draw tool: the next press on the preview draws this kind.
    pub(crate) shape_tool: Option<cap_project::ShapeKind>,
    pub(crate) shape_tool_menu: bool,
    pub(crate) shape_tool_trigger: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// What a new shape is: the kind last drawn, added or picked.
    pub(crate) last_shape_kind: cap_project::ShapeKind,
    pub(crate) shape_clipboard: Vec<cap_project::ShapeSegment>,

    preview_quality: crate::store::EditorPreviewQuality,
    preview_speed: cap_editor::PreviewSpeed,
    /// The transport's Enhance toggle: the paused preview shows the enhanced
    /// frame. Never saved with the project.
    pub(crate) preview_enhance: bool,
    /// Compare is held down: the paused preview shows the original.
    /// The Enhance chip's bounds, for anchoring its card.
    enhance_chip_bounds: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    enhance_hovered: bool,
    enhance_card: Option<Entity<enhance::EnhanceCard>>,
    enhance_card_task: Option<gpui::Task<()>>,
    pub(crate) tracks: TrackLanes,
    toolbar_menu: Option<OpenToolbarMenu>,
    text_menu: Option<OpenTextMenu>,
    text_style_clipboard: Option<crate::editor_panels::TextStyle>,
    frame_controls: frame::FrameControls,
    add_track: Option<AddTrackMenu>,
    add_track_opens: usize,
    voiceover: Option<voiceover::Voiceover>,
    pub(crate) audio_picker: Option<crate::editor_audio::AudioPicker>,
    /// Add Keystrokes is open, to add key presses from this time on.
    pub(crate) key_prompt: Option<f64>,
    pub(crate) audio_picker_generation: u64,
    pub(crate) audio_import_pending: Option<u64>,
    audio_picker_request: Option<AudioImportRequest>,
    /// A transient line over the player: the one place an action that cannot
    /// apply says so (the editor has no toast host of its own).
    pub(crate) notice: Option<EditorNotice>,
    notice_seq: u64,
    /// While a shot is being auditioned, the time playback stops itself at.
    play_until: Option<f64>,
    /// The empty 3D lane's "How many shots?" picker, and the pill under the
    /// pointer in it or in the panel's Auto scene row -- which is what the
    /// lane draws its preview ghosts from.
    pub(crate) camera3d_picker: bool,
    pub(crate) camera3d_count_hover: Option<usize>,
    /// The user's drag on the resize grip. `None` means the card hugs its
    /// track rows and re-hugs whenever a track is added or removed.
    timeline_height_override: Option<f32>,
    initial_timeline_rows: Option<usize>,
    timeline_resize: Option<(f32, f32)>,
    /// The header's Presets dropdown (`PresetsDropdown.tsx`), and whichever
    /// of its three dialogs is up. The dialog closes the menu when it opens,
    /// exactly as the Solid dialogs replace the dropdown.
    presets_menu: Option<PresetsMenu>,
    /// The look shown on the video while its card is hovered, and the
    /// project to put back when the pointer leaves.
    look_preview: Option<(usize, ProjectConfiguration)>,
    preset_dialog: Option<PresetDialog>,
    style_presets: style_preset_ui::StylePresetsState,
    caption_sync_signature: Option<u64>,
    pub(crate) export: Option<ExportUi>,
    pub(crate) sharing: Option<cap_project::SharingMeta>,
    /// The panel's Clips tab (`ClipsSidebar.tsx`): while open, the config
    /// sidebar's place in the panel draws the clips list instead.
    pub(crate) clips: crate::editor_clips::ClipsState,
    pub(crate) transcript: crate::transcript::TranscriptState,
    transcript_view: Entity<EditorSectionView>,
    /// The right-hand panel's shared width and its grip drag.
    pub(crate) panel: crate::editor_side_panel::PanelState,
    panel_overlay_open: bool,
    pub(crate) panel_fade: Entity<crate::editor_side_panel::PanelFade>,
    pub(crate) panel_switcher_view: Entity<EditorSectionView>,
}

struct PresetsMenu {
    origin: gpui::Point<Pixels>,
    store: crate::presets::PresetsStore,
    /// An open per-preset submenu: which row, and where it was summoned.
    submenu: Option<(PresetRow, gpui::Point<Pixels>)>,
    scroll: gpui::ScrollHandle,
    /// The look the project wears, found once when the menu opens: finding
    /// it compares the project against every look, too much for each frame.
    current_look: Option<&'static str>,
}

/// A row of the presets menu: the built-in Default, or a saved preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresetRow {
    Default,
    Saved(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresetDialog {
    Create { default: bool },
    Rename { index: usize },
    Delete { index: usize },
    Style(style_preset_ui::StyleDialog),
}

/// The add-track tray, computed once when it opens. It slides out of the
/// gutter's right edge with its bottom on the ruler's baseline (Kobalte
/// `placement: "right-end"` on the gutter anchor, `TrackManager.tsx`), so
/// every track type is on screen at once and nothing scrolls.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AddTrackMenu {
    left: Pixels,
    /// Distance from the window's bottom edge to the tray's bottom edge.
    bottom: Pixels,
    /// Bumped per open so the entrance animation replays each time.
    generation: usize,
    hovered: Option<TrackKind>,
}

const ADD_TRACK_TRAY_ANIMATION: Duration = Duration::from_millis(620);
const ADD_TRACK_TRAY_IN_MS: f32 = 220.;
const ADD_TRACK_TRAY_SLIDE: f32 = 12.;
const ADD_TRACK_TILE_DELAY_MS: f32 = 60.;
const ADD_TRACK_TILE_STAGGER_MS: f32 = 24.;
const ADD_TRACK_TILE_IN_MS: f32 = 320.;
const ADD_TRACK_TILE_SLIDE: f32 = 10.;

fn ease_out_quint(t: f32) -> f32 {
    1. - (1. - t).powi(5)
}

/// `cubic-bezier(0.34, 1.35, 0.64, 1)`-style overshoot: lands past 1 and
/// settles back, which is what makes the tiles feel like they pop in.
fn ease_out_back(t: f32) -> f32 {
    let c1 = 1.35;
    let c3 = c1 + 1.;
    let x = t - 1.;
    1. + c3 * x * x * x + c1 * x * x
}

fn add_track_tray_progress(delta: f32) -> f32 {
    ease_out_quint(
        (delta * ADD_TRACK_TRAY_ANIMATION.as_millis() as f32 / ADD_TRACK_TRAY_IN_MS).clamp(0., 1.),
    )
}

fn add_track_tile_progress(delta: f32, index: usize) -> f32 {
    let elapsed = delta * ADD_TRACK_TRAY_ANIMATION.as_millis() as f32
        - ADD_TRACK_TILE_DELAY_MS
        - index as f32 * ADD_TRACK_TILE_STAGGER_MS;
    ease_out_back((elapsed / ADD_TRACK_TILE_IN_MS).clamp(0., 1.))
}

const CLIP_MENU_WIDTH: f32 = 300.;
/// `DEFAULT_CLIP_TRANSITION_DURATION` (`ED/clip-transitions.ts`).
const DEFAULT_CLIP_TRANSITION_DURATION: f64 = 0.5;
/// Lengths longer than half the shorter clip are left out of the menu.
const CLIP_TRANSITION_DURATIONS: [f64; 4] = [0.25, 0.5, 1.0, 1.5];
const TRANSITION_POPOVER_WIDTH: f32 = 340.;
/// A press this close to a transition's edge resizes it.
const TRANSITION_EDGE_PX: f32 = 6.;
const TRANSITION_JOIN_CHIP: f32 = 18.;

/// The transition editor: opened by clicking a transition on the timeline,
/// adding one at a cut, or from the clip menu.
#[derive(Clone, Copy)]
struct TransitionPopover {
    index: usize,
    left: Pixels,
    anchor: ClipMenuAnchor,
    /// The kind tile under the pointer, whose preview plays.
    hovered: Option<cap_project::ClipTransitionType>,
    /// The two clips the transition joins, so an edit that renumbers the
    /// clips (a split, a delete, an undo) closes the popover instead of
    /// leaving it on another cut.
    clips: [TransitionClipKey; 2],
}

type TransitionClipKey = (u32, u64, u64);

fn transition_clip_keys(
    timeline: &TimelineConfiguration,
    index: usize,
) -> Option<[TransitionClipKey; 2]> {
    let key = |segment: &cap_project::TimelineSegment| {
        (
            segment.recording_clip,
            segment.start.to_bits(),
            segment.end.to_bits(),
        )
    };
    Some([
        key(timeline.segments.get(index.checked_sub(1)?)?),
        key(timeline.segments.get(index)?),
    ])
}
const TEXT_MENU_WIDTH: f32 = 250.;
/// Roughly the menu's laid-out height; only decides which side of its anchor
/// the card opens on.
const CLIP_MENU_HEIGHT_ESTIMATE: f32 = 510.;

/// The clip settings menu (`ClipSettingsControl`, `TL/ClipTrack.tsx`), opened
/// from the clip's cog or by right-clicking the clip.
#[derive(Clone, Copy)]
struct ClipSpeedMenu {
    index: usize,
    /// Left edge, clamped so the card stays inside the window.
    left: Pixels,
    anchor: ClipMenuAnchor,
}

#[derive(Clone, Copy, Debug)]
enum ClipMenuAnchor {
    /// Grows upward from just above the anchor point (the usual case: the
    /// timeline sits at the bottom of the window).
    Above { bottom: Pixels },
    /// Hangs below the anchor when there is no room above it.
    Below { top: Pixels },
}

fn clip_menu_placement(
    index: usize,
    origin: Point<Pixels>,
    viewport: gpui::Size<Pixels>,
    menu_width: f32,
) -> ClipSpeedMenu {
    let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
    let left = px((f32::from(origin.x) - 8.)
        .min(width - menu_width - 12.)
        .max(12.));
    let y = f32::from(origin.y);
    let room_above = y - 20.;
    let room_below = height - y - 20.;
    let anchor = if room_above >= CLIP_MENU_HEIGHT_ESTIMATE || room_above >= room_below {
        ClipMenuAnchor::Above {
            bottom: px(height - y + 8.),
        }
    } else {
        ClipMenuAnchor::Below { top: px(y + 8.) }
    };
    ClipSpeedMenu {
        index,
        left,
        anchor,
    }
}

enum ClipMenuTrailing {
    None,
    Hint(&'static str),
    Gated(&'static [&'static str], &'static str),
    Kbd(&'static str),
    Value(&'static str),
}

fn format_clip_speed(speed: f64) -> String {
    if (speed - speed.round()).abs() < 1e-6 {
        format!("{}x", speed.round() as i32)
    } else {
        format!("{speed}x")
    }
}

fn clip_menu_toggle_row(
    theme: &Theme,
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    description: &'static str,
    checked: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(40.))
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(8.))
        .px(px(8.))
        .cursor_pointer()
        .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
        .child(
            svg()
                .path(icon)
                .size(px(14.))
                .flex_none()
                .text_color(Hsla::from(if checked {
                    theme.editor.accent_ink
                } else {
                    theme.editor.text_2
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(Hsla::from(theme.editor.text_1))
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(Hsla::from(theme.editor.text_3))
                        .child(description),
                ),
        )
        .child(ui::Toggle::plain(
            theme,
            SharedString::from(format!("{id}-toggle")),
            checked,
        ))
}

fn clip_menu_row(
    theme: &Theme,
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    trailing: ClipMenuTrailing,
    enabled: bool,
    danger: bool,
) -> gpui::Stateful<gpui::Div> {
    let red = Hsla::from(gpui::rgb(0xf87171));
    let red_wash = Hsla {
        a: 0.10,
        ..Hsla::from(gpui::rgb(0xef4444))
    };
    let text = if !enabled {
        Hsla::from(theme.editor.text_3)
    } else if danger {
        red
    } else {
        Hsla::from(theme.editor.text_1)
    };
    let icon_color = if !enabled {
        Hsla::from(theme.editor.text_3)
    } else if danger {
        red
    } else {
        Hsla::from(theme.editor.text_2)
    };
    let hover_bg = if danger {
        red_wash
    } else {
        Hsla::from(theme.editor.ctl_hover)
    };
    let row = div()
        .id(id)
        .h(px(32.))
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(8.))
        .px(px(8.))
        .text_size(px(12.5))
        .text_color(text)
        .when(enabled, |this| {
            this.cursor_pointer().hover(move |this| this.bg(hover_bg))
        })
        .child(
            svg()
                .path(icon)
                .size(px(14.))
                .flex_none()
                .text_color(icon_color),
        )
        .overflow_hidden();
    let row = row.child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label),
    );
    let reason = match trailing {
        ClipMenuTrailing::Hint(hint) | ClipMenuTrailing::Gated(_, hint) if !enabled => Some(hint),
        _ => None,
    };
    let tooltip_theme = *theme;
    let row = row.when_some(reason, |row, hint| {
        row.tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
            .tooltip(move |_, cx| ui::Tooltip::new(&tooltip_theme, hint).view(cx))
    });
    let keys = |keys: &'static [&'static str]| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .when(!enabled, |this| this.opacity(0.45))
            .children(keys.iter().map(|key| ui::KbdChip::row(theme, key)))
    };
    match trailing {
        ClipMenuTrailing::Gated(gated, _) if !gated.is_empty() => row.child(keys(gated)),
        ClipMenuTrailing::Kbd(key) if enabled => row.child(ui::KbdChip::row(theme, key)),
        ClipMenuTrailing::Value(value) => row.child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(Hsla::from(theme.editor.text_3))
                .child(value),
        ),
        _ => row,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarMenu {
    AspectRatio,
    PreviewSpeed,
    CaptionDownload,
    AddClips,
    FrameImage,
}

struct OpenToolbarMenu {
    kind: ToolbarMenu,
    state: ui::MenuState,
}

struct OpenTextMenu {
    index: usize,
    indices: Vec<usize>,
    placement: ClipSpeedMenu,
}

impl EditorWindow {
    pub fn new(project_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        cx.on_release(|this: &mut Self, cx| {
            crate::screenshot_card::evict_images(this.camera_pictures_drawn.take(), cx);
            crate::recordings_overlay::editor_closed(cx);
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.wake_blank_start(cx);
            } else {
                this.blank_start_backgrounded();
                if let Some(crop) = this.crop.as_mut()
                    && crop.keys.release()
                {
                    cx.notify();
                }
                let minimap_canceled = this.minimap_drag.take().is_some();
                this.cancel_clip_body(cx);
                let lane_reorder_canceled = this.lane_reorder.is_some();
                if lane_reorder_canceled {
                    this.cancel_lane_reorder(cx);
                }
                if minimap_canceled {
                    cx.notify();
                }
            }
        })
        .detach();
        // `CapWindowId::Editor`'s `Destroyed` arm drops the window from
        // `EditorWindowIds`, disposes the instance and calls
        // `restore_main_windows_if_no_editors` (`lib.rs:5777-5792`). Deferred
        // out of the callback -- it fires with the App borrowed.
        let path = project_path.clone();
        let window_id = window.window_handle().window_id();
        window.on_window_should_close(cx, move |window, cx| {
            let blocked = window.root::<Self>().flatten().and_then(|editor| {
                editor.update(cx, |editor, cx| {
                    if let Some(reason) = editor.busy_reason() {
                        return Some(reason.to_string());
                    }
                    editor.flush_pending_saves(cx).err()
                })
            });
            if let Some(message) = blocked {
                #[cfg(target_os = "linux")]
                if window.root::<Self>().flatten().is_some_and(|editor| {
                    editor.read(cx).export.as_ref().is_some_and(|export| {
                        export.phase == crate::editor_export::ExportPhase::ChoosingFile
                    })
                }) {
                    let response = crate::editor_modal::retained_alert(&message, window, cx);
                    cx.spawn(async move |_| response.await).detach();
                    return false;
                }
                cx.spawn(async move |_| {
                    crate::platform::alert_dialog(
                        tr::editor::modal::recording_retained(),
                        &message,
                    );
                })
                .detach();
                return false;
            }
            let path = path.clone();
            crate::transcription::cancel_refinement(&path);
            cx.defer(move |cx| crate::app_windows::editor_closed(&path, window_id, cx));
            true
        });

        let name_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_disabled(true, cx);
            input
        });
        let hex_targets = [
            crate::editor_sidebar::ColorTarget::BackgroundColor,
            crate::editor_sidebar::ColorTarget::GradientFrom,
            crate::editor_sidebar::ColorTarget::GradientTo,
            crate::editor_sidebar::ColorTarget::BorderColor,
        ];
        let hex_inputs: HashMap<_, _> = hex_targets
            .iter()
            .map(|target| {
                (
                    *target,
                    cx.new(|cx| ui::TextInputState::single_line(window, cx)),
                )
            })
            .collect();
        let mut text_events = vec![cx.subscribe_in(
            &name_input,
            window,
            |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                this.on_name_event(event, window, cx)
            },
        )];
        for (target, input) in &hex_inputs {
            let target = *target;
            text_events.push(cx.subscribe_in(
                input,
                window,
                move |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                    this.on_hex_event(target, event, window, cx)
                },
            ));
        }
        let picker_hex = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        text_events.push(cx.subscribe_in(
            &picker_hex,
            window,
            |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                this.on_picker_hex_event(event, window, cx)
            },
        ));
        let preset_name_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_placeholder(tr::editor::window::presets::name_placeholder());
            input
        });
        text_events.push(cx.subscribe_in(
            &preset_name_input,
            window,
            |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| match event {
                ui::TextInputEvent::Confirmed => this.commit_preset_dialog(window, cx),
                ui::TextInputEvent::Cancelled => {
                    this.preset_dialog = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        let markers_state = markers::MarkersState::new(window, cx, &mut text_events);
        let player_frame_rect = crate::editor_canvas::canvas_rect_cell();
        let preview_canvas_px = PreviewCanvasPx::default();
        let preview_paints = Rc::new(PreviewPaints::default());
        let preview = cx.new({
            let frame_rect = player_frame_rect.clone();
            let canvas_px = preview_canvas_px.clone();
            let paints = preview_paints.clone();
            let editor = cx.entity().downgrade();
            move |_| PreviewFrameView::new(frame_rect, canvas_px, paints, editor)
        });
        let editor = cx.entity();
        let header = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::Header, cx)
        });
        text_events.push(cx.observe(&name_input, {
            let header = header.clone();
            move |_, _, cx| header.update(cx, |_, cx| cx.notify())
        }));
        let toolbar = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::Toolbar, cx)
        });
        let transport_controls = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::Transport, cx)
        });
        let sidebar_view = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::Sidebar, cx)
        });
        let blank_start_view = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::BlankStart, cx)
        });
        let sidebar_rail_view = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::SidebarRail, cx)
        });
        let transcript_view = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::Transcript, cx)
        });
        let panel_switcher_view = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::PanelSwitcher, cx)
        });
        let timeline_view = cx.new({
            let editor = editor.clone();
            move |cx| EditorSectionView::new(&editor, EditorSection::Timeline, cx)
        });
        let timeline_overlay_view =
            cx.new(move |cx| EditorSectionView::new(&editor, EditorSection::TimelineOverlay, cx));
        Self::watch_saving_progress(project_path.clone(), cx);

        Self {
            // No material and no transparency: `applyMacOSWindowMaterial` runs
            // in the `(window-chrome)` layout and `/editor` is not one of its
            // routes, and `is_transparent()` (`windows.rs:1069-1082`) does not
            // list Editor. The root paints `bg-gray-2 dark:bg-gray-1`.
            theme: Theme::for_window(window, cx, false),
            sharing: RecordingMeta::load_for_project(&project_path)
                .ok()
                .and_then(|meta| meta.sharing),
            pending_save: Rc::new(RefCell::new(PendingProjectSave::new(project_path.clone()))),
            open_project: None,
            project_path,
            state: LoadState::Loading,
            preparing_consumer: None,
            preparing_candidate_frame: None,
            preparing_retry_pending: false,
            preparing_sequence: 0,
            preparing_presentation: None,
            saving_percent: None,
            ordinary_handoff_frame: None,
            #[cfg(debug_assertions)]
            preparing_auto_played: false,
            #[cfg(debug_assertions)]
            preparing_frame_presented: false,
            preparing_seed: None,
            latest_frame: None,
            #[cfg(not(target_os = "macos"))]
            preview_stream: gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8),
            preview,
            preview_paints,
            waiting_frame: WaitingFrame::default(),
            preview_canvas_px,
            sharp_preview: None,
            paused_requests: None,
            header,
            toolbar,
            transport_controls,
            transport_drawn: Cell::new(None),
            camera_pictures_drawn: RefCell::new(Vec::new()),
            sidebar_view,
            sidebar_rail_view,
            blank_start_view,
            blank_start: blank_start::BlankStart::default(),
            blank_panel: blank_start::BlankPanel::default(),
            blank_drop: blank_start::BlankDrop::default(),
            timeline_view,
            timeline_overlay_view,
            timeline_rows_key: Cell::new(None),
            timeline_overlay_merged: Cell::new(None),
            timeline_drawn: TimelineView::default(),
            frame_layout: None,
            instance: None,
            #[cfg(test)]
            headless_editor: false,
            audio_levels: None,
            focus: cx.focus_handle(),
            playing: false,
            playhead: 0.0,
            last_playhead_redraw: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
            playhead_epoch_live: false,
            playhead_epoch_start: 0,
            total: 0.0,
            transport: None,
            scrub: None,
            stats: None,
            play_mark: None,
            timeline: TimelineModel::default(),
            view: TimelineView::default(),
            playback_follow: timeline::PlaybackFollow::default(),
            fitted: false,
            restore_transform: None,
            zoom_slider_track: ui::SliderTrack::default(),
            zoom_slider_drag: false,
            project: ProjectConfiguration::default(),
            history: ProjectHistory::new(ProjectConfiguration::default()),
            selection: None,
            split_mode: false,
            split_preview: None,
            hovered_segment: None,
            scene_preview_time: None,
            hovered_gutter: None,
            drag: None,
            lane_reorder: None,
            playback_tick: 0,
            generating_auto_zoom: false,
            auto_zoom_message: None,
            timeline_locale: crate::i18n::current(),
            zoom_prompt_dismissed: false,
            hovering_generate_zoom: false,
            generating_keyboard: false,
            keyboard_generation_message: None,
            key_lane_offer: crate::editor_tabs::KeyLaneOffer::AddByHand,
            key_lane_probe: None,
            key_lane_stale: true,
            keyboard_refresh_pending: false,
            keyboard_refresh_step: None,
            clip_speed: None,
            markers: markers_state,
            range: timeline_tools::RangeState::default(),
            transition_popover: None,
            transition_drag_base: None,
            timeline_scroll: gpui::ScrollHandle::new(),
            minimap_drag: None,
            drag_snap_targets: snap::SnapTargets::default(),
            drag_snap_time: None,
            clip_draft: None,
            clip_anim: None,
            clip_anim_generation: 0,
            clip_display_durations: Vec::new(),
            recording_duration: 0.0,
            has_camera: false,
            multiple_clips: false,
            recorded_cursor_family: None,
            save_task: None,
            imported_waveforms_stale: true,
            imported_waveforms_loading: false,
            imported_waveform_requests: HashMap::new(),
            name_input,
            hex_inputs,
            picker_hex,
            preset_name_input,
            fields: HashMap::new(),
            field_editing: None,
            _text_events: text_events,
            sidebar: crate::editor_sidebar::SidebarState::new(&ProjectConfiguration::default()),
            cursor_capture: crate::store::GeneralSettings::load().custom_cursor_capture,
            crop: None,
            crop_snap_to_ratio: true,
            crop_area_rect: ui::SliderTrack::default(),
            player_frame_rect,
            canvas_selection: None,
            hovered_canvas: None,
            player_panel_bounds: ui::SliderTrack::default(),
            player_panel_hovered: false,
            canvas_drag: None,
            canvas_drag_rect: None,
            canvas_drag_camera_rect: None,
            canvas_overlay_rect: None,
            snap_guides: Vec::new(),
            shape_drag: None,
            shape_hover: None,
            quick_tool: None,
            mask_drag: None,
            shape_tool: None,
            shape_tool_menu: false,
            shape_tool_trigger: Rc::new(std::cell::Cell::new(None)),
            last_shape_kind: cap_project::ShapeKind::Arrow,
            shape_clipboard: Vec::new(),
            preview_quality: crate::store::GeneralSettings::load().editor_preview_quality,
            preview_speed: crate::store::GeneralSettings::load().editor_preview_speed,
            // Enhance was once two switches, one for the paused preview and
            // one for exports; either being on turns the one switch on.
            preview_enhance: crate::store::GeneralSettings::load().editor_preview_enhance
                || crate::editor_export::ExportUi::load().enhance_quality,
            enhance_chip_bounds: Rc::new(Cell::new(None)),
            enhance_hovered: false,
            enhance_card: None,
            enhance_card_task: None,
            tracks: TrackLanes::from_project(&ProjectConfiguration::default(), false),
            toolbar_menu: None,
            text_menu: None,
            text_style_clipboard: None,
            frame_controls: frame::FrameControls::default(),
            add_track: None,
            add_track_opens: 0,
            voiceover: None,
            audio_picker: None,
            key_prompt: None,
            audio_picker_generation: 0,
            audio_import_pending: None,
            audio_picker_request: None,
            notice: None,
            notice_seq: 0,
            play_until: None,
            camera3d_picker: false,
            camera3d_count_hover: None,
            timeline_height_override: None,
            initial_timeline_rows: None,
            timeline_resize: None,
            presets_menu: None,
            look_preview: None,
            preset_dialog: None,
            style_presets: style_preset_ui::StylePresetsState::load(),
            caption_sync_signature: None,
            export: None,
            clips: crate::editor_clips::ClipsState::default(),
            transcript: crate::transcript::TranscriptState::new(cx.focus_handle()),
            transcript_view,
            panel: crate::editor_side_panel::PanelState::load(window.window_handle()),
            panel_overlay_open: false,
            panel_fade: cx.new(|_| crate::editor_side_panel::PanelFade::default()),
            panel_switcher_view,
        }
    }

    /// `frameNumberToRender`'s time: `previewTime ?? playbackTime`
    /// (`Editor.tsx:515-519`), floored at zero.
    /// Where the playhead stands, for the panels that mark the pose on it.
    fn player_width(&self, viewport_width: f32) -> f32 {
        editor_player_width(viewport_width, self.panel_width(viewport_width))
    }

    /// The right-hand panel's body: the sidebar's cached section (Style and
    /// Clips) or the transcript's own, so a playing transcript repaints alone.
    pub(crate) fn cached_panel_body(
        &self,
        transcript: bool,
        style: StyleRefinement,
    ) -> gpui::AnyElement {
        if transcript {
            self.transcript_view
                .clone()
                .cached(style)
                .into_any_element()
        } else {
            self.sidebar_view.clone().cached(style).into_any_element()
        }
    }

    pub(crate) fn playhead_time(&self) -> f64 {
        self.playhead
    }

    pub(crate) fn preview_or_playhead(&self) -> f64 {
        self.view.preview_time.unwrap_or(self.playhead).max(0.0)
    }

    pub(crate) fn preview_resolution(&self) -> XY<u32> {
        preview_resolution(self.preview_quality)
    }

    /// The transport's own play toggle, reachable from the crop dialog's open
    /// path (which stops playback first).
    pub(crate) fn toggle_play_from_crop(&mut self, cx: &mut Context<Self>) {
        self.stop_playback(cx);
    }

    /// Hand the close path the pending write, so a `.cap` closed inside the
    /// 250ms debounce still lands on disk -- `onCleanup(() => { ...
    /// flushProjectConfig() })` (`ED/context.ts:1246-1252`).
    pub(crate) fn pending_save(&self) -> Rc<RefCell<PendingProjectSave>> {
        self.pending_save.clone()
    }

    pub(crate) fn flush_pending_saves(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(reason) = self.voiceover_busy_reason() {
            return Err(reason.to_owned());
        }
        self.commit_pretty_name(cx)?;
        self.pending_save
            .borrow_mut()
            .try_flush()
            .map_err(|error| tr::editor::window::save_failed(self.project_path.display(), error))
    }

    /// Every lazily-created field's subscription lives here for the window's
    /// lifetime; dropping one would stop the field reporting.
    pub(crate) fn push_text_subscription(&mut self, subscription: gpui::Subscription) {
        self._text_events.push(subscription);
    }

    /// Where focus goes when a menu opens or a field commits: the root, so the
    /// window's own key handling (and the menu's arrows) resume.
    pub(crate) fn focus_handle_for_menu(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub fn set_summary(
        &mut self,
        summary: ProjectSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.timeline = summary.timeline.clone();
        self.clip_display_durations = summary.clip_display_durations.clone();
        self.recording_duration = summary.recording_duration;
        self.has_camera = summary.has_camera;
        self.multiple_clips = summary.multiple_clips;
        self.recorded_cursor_family = summary.recorded_cursor_family;
        // `zoom: zoomOutLimit()` is the store's *initial* value
        // (`ED/context.ts:1455`), so it is set the moment a duration exists --
        // the on-mount 80px fit then narrows it on the first render that knows
        // the timeline's width.
        if self.preparing_presentation.is_none() {
            self.view.transform = Transform::initial(summary.duration);
        }
        self.name_input.update(cx, |input, cx| {
            input.set_text(summary.pretty_name.clone(), cx);
            input.set_disabled(false, cx);
        });
        self.state = LoadState::Ready(Box::new(summary));
        cx.notify();
        window.refresh();
    }

    /// The project `EditorInstance::new` actually loaded, which may differ from
    /// the pre-flight's: the constructor synthesises a timeline and clip
    /// offsets for a raw bundle and writes them back
    /// (`editor_instance.rs:227, 263`). This is the config every edit mutates
    /// from here on, and the first entry on the undo stack.
    pub fn set_project(
        &mut self,
        config: ProjectConfiguration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.style_target = None;
        self.sidebar.menu = None;
        self.selection = None;
        self.canvas_selection = None;
        self.project = config;
        self.synchronize_caption_track(true);
        self.transcript.dirty = true;
        self.history = ProjectHistory::new(self.project.clone());
        self.tracks = TrackLanes::from_project(&self.project, self.has_camera);
        self.refresh_blank_start(true);
        if !self.blank_start_shown() {
            crate::library::release_fresh_blank(&self.project_path, cx);
        }
        self.rebuild_timeline();
        // The sidebar's own signals are seeded from the config the instance
        // actually loaded, not the pre-flight's: `backgroundSourceTab`'s
        // initial value reads `background.padding`/`rounding` (`CS:1799-1802`).
        self.flush_animated_gradient_selection();
        self.sidebar = crate::editor_sidebar::SidebarState::new(&self.project);
        self.sidebar_loaded(window, cx);
        cx.notify();
        window.refresh();
    }

    /// Re-derive the drawn model from the live config. Runs after every edit;
    /// the waveforms arrive separately and later, so whatever has landed is
    /// carried across.
    fn rebuild_edited_timeline(&mut self, cx: &mut Context<Self>) {
        let previous = self.total;
        self.rebuild_timeline();
        if self.total != previous && self.playing && !self.voiceover_capture_active() {
            self.stop_playback(cx);
        }
        if self.total < previous && self.view.transform.position >= self.total {
            self.view
                .transform
                .set_position(self.total - self.view.transform.zoom * 0.85, self.total);
        }
    }

    fn rebuild_timeline(&mut self) {
        self.key_lane_stale = true;
        self.dismiss_transient_menus();
        let mic = std::mem::take(&mut self.timeline.mic_waveforms);
        let system = std::mem::take(&mut self.timeline.system_waveforms);
        let imported = std::mem::take(&mut self.timeline.imported_waveforms);
        let waveform_paths = self.timeline.waveform_paths.clone();
        let platform = self.summary().and_then(|summary| summary.platform.clone());
        self.timeline = TimelineModel::build_with_lanes_for(
            &self.project,
            self.has_camera,
            self.multiple_clips,
            &self.tracks,
            platform.as_ref(),
        );
        self.refresh_blank_start(false);
        if self.summary().is_some_and(|summary| summary.blank) {
            self.timeline
                .label_blank_canvas(self.project.timeline.as_ref());
        }
        self.timeline.mic_waveforms = mic;
        self.timeline.system_waveforms = system;
        self.timeline.imported_waveforms = imported;
        self.timeline.waveform_paths = waveform_paths;
        self.imported_waveforms_stale = true;
        self.refresh_markers();
        if self.timeline.total_duration > 0.0 {
            self.total = self.timeline.total_duration;
            // Deleting or trimming the clip under the playhead shortens the
            // timeline past it; bring the playhead back to the new end the way
            // `setPlayhead` clamps it (`ED/context.ts:2424`).
            if let Some(end) = playhead_past_end(self.playhead, self.total) {
                self.apply_seek(end);
            }
        }
    }

    /// The transient popovers a project change closes, shared by the full
    /// rebuild and the frame-only path so the two cannot drift.
    fn dismiss_transient_menus(&mut self) {
        dismiss_indexed_sidebar_menu(&mut self.sidebar.menu);
        self.text_menu = None;
        self.range.menu = None;
        if let Some(popover) = self.transition_popover {
            let still_there = self.project.timeline.as_ref().is_some_and(|timeline| {
                timeline.effective_transition(popover.index).is_some()
                    && transition_clip_keys(timeline, popover.index) == Some(popover.clips)
            });
            if !still_there {
                self.transition_popover = None;
            }
        }
    }

    /// `getMicWaveforms()` / `getSystemAudioWaveforms()` resolving
    /// (`ED/context.ts:1526-1539`). Plain state, not a resource: the decode
    /// runs in the background after the editor opens, so the waveform simply
    /// appears once it lands and the editor never falls back to a skeleton.
    pub fn set_waveforms(
        &mut self,
        mic: Vec<std::sync::Arc<Vec<f32>>>,
        system: Vec<std::sync::Arc<Vec<f32>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.timeline.mic_waveforms = mic;
        self.timeline.system_waveforms = system;
        self.refresh_audio_levels();
        cx.notify();
        window.refresh();
    }

    /// Peak tables for imported audio. The samples come from the editor's
    /// music decode cache, which the editor already fills on open and which
    /// playback reads, so a file is decoded once for both and the waveform
    /// only adds a single pass over samples already in memory. Nothing runs
    /// while a drag is live; the drop's rebuild picks the final range up.
    fn sync_imported_waveforms(&mut self, cx: &mut Context<Self>) {
        if !self.imported_waveforms_stale
            || self.imported_waveforms_loading
            || self.drag.is_some()
            || !self.project_ready()
        {
            return;
        }
        let Some(instance) = self.instance.clone() else {
            return;
        };
        self.imported_waveforms_stale = false;

        let wanted = cap_editor::music_track_ranges(&self.project);
        if self
            .timeline
            .imported_waveforms
            .keys()
            .any(|path| !wanted.contains_key(path.as_str()))
        {
            let mut kept = (*self.timeline.imported_waveforms).clone();
            kept.retain(|path, _| wanted.contains_key(path.as_str()));
            self.timeline.imported_waveforms = Arc::new(kept);
        }
        self.imported_waveform_requests
            .retain(|path, _| wanted.contains_key(path.as_str()));

        let mut missing = Vec::new();
        for (path, range) in wanted {
            let drawn = self
                .timeline
                .imported_waveforms
                .get(path)
                .is_some_and(|windows| {
                    range
                        .iter()
                        .all(|&r| windows.iter().any(|waveform| waveform.covers(r)))
                });
            let requested = self
                .imported_waveform_requests
                .get(path)
                .is_some_and(|requested| {
                    range
                        .iter()
                        .all(|&(a, b)| requested.iter().any(|&(start, end)| start <= a && b <= end))
                });
            if !drawn && !requested {
                self.imported_waveform_requests
                    .insert(path.to_string(), range);
                missing.push(path.to_string());
            }
        }
        if missing.is_empty() {
            return;
        }

        self.imported_waveforms_loading = true;
        let project = self.project.clone();
        let load =
            gpui_tokio::Tokio::spawn(
                cx,
                async move { instance.load_music_tracks_for(project).await },
            );
        cx.spawn(async move |this, cx| {
            let waveforms = match load.await {
                Ok(tracks) => {
                    cx.background_executor()
                        .spawn(async move {
                            let started = Instant::now();
                            let waveforms = missing
                                .into_iter()
                                .filter_map(|path| {
                                    let waveform = tracks
                                        .get(&path)?
                                        .iter()
                                        .map(|audio| timeline::ImportedWaveform::from_audio(audio))
                                        .collect::<Vec<_>>();
                                    Some((path, waveform))
                                })
                                .collect::<Vec<_>>();
                            tracing::info!(
                                files = waveforms.len(),
                                peaks_ms = started.elapsed().as_secs_f64() * 1e3,
                                "imported audio waveforms ready"
                            );
                            waveforms
                        })
                        .await
                }
                Err(_) => Vec::new(),
            };
            this.update(cx, |view, cx| {
                view.imported_waveforms_loading = false;
                view.imported_waveforms_stale = true;
                if !waveforms.is_empty() {
                    let mut next = (*view.timeline.imported_waveforms).clone();
                    next.extend(waveforms);
                    view.timeline.imported_waveforms = Arc::new(next);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- Editing: the write path ---------------------------------------------

    /// Every mutation goes through here.
    ///
    /// The Tauri editor's writes fan out three ways from one store change, and
    /// so do these:
    ///
    /// * **the undo stack** -- the tracked memo snapshots the store
    ///   (`ED/context.ts:1921-1929`), suppressed while a drag holds the pause;
    /// * **the renderer** -- `updateProjectConfigInMemory(config, frame, fps,
    ///   base)` (`Editor.tsx:536-541`) pushes the config into
    ///   `editor_instance.project_config` *and* re-renders the current frame
    ///   through `preview_tx`, which is what makes an edit visible
    ///   immediately;
    /// * **the disk** -- `scheduleProjectConfigSave`'s 250ms debounce
    ///   (`ED/context.ts:1235-1244`), so a drag writes once rather than sixty
    ///   times.
    fn edit_caption_project(
        &mut self,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !change(&mut self.project) {
            return false;
        }
        self.project_changed(window, cx);
        true
    }

    /// A double-click on a zoom or scene handle runs that edge to its
    /// neighbour, and one inside an audio fade resets it. The segment the
    /// first click selected stays selected, as it did in 0.6.0. `pointer_time`
    /// is the time under the pointer without the snap to zero near the
    /// timeline's start, the same mapping the hit test used.
    #[allow(clippy::too_many_arguments)]
    fn double_click_segment(
        &mut self,
        kind: TrackKind,
        lane: u32,
        hit: edits::Hit,
        pointer_time: f64,
        secs_per_pixel: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let selection = self.selection.clone();
        let changed = match (kind, hit) {
            (TrackKind::Zoom | TrackKind::Scene, edits::Hit::Handle { index, start }) => {
                let segments = self.timeline.segments(kind);
                if index >= segments.len() {
                    return false;
                }
                let edge =
                    edits::fill_gap_edge(segments, lane, index, start, self.total_duration());
                let changed = self.edit(
                    |timeline| {
                        if start {
                            edits::set_segment_start(timeline, kind, index, edge)
                        } else {
                            edits::set_segment_end(timeline, kind, index, edge)
                        }
                    },
                    window,
                    cx,
                );
                if changed {
                    self.set_preview_time(edge);
                    self.note_edit("fill-gap", Some(kind));
                }
                changed
            }
            // A short fade lies wholly inside the 10 px trim-handle zone, so a
            // handle hit can be a fade double-click too.
            (TrackKind::Audio, edits::Hit::Body { index } | edits::Hit::Handle { index, .. }) => {
                let Some(fade_in) = self
                    .project
                    .timeline
                    .as_ref()
                    .and_then(|timeline| timeline.audio_segments.get(index))
                    .and_then(|segment| {
                        edits::fade_reset_at(
                            segment.start,
                            segment.end,
                            segment.fade_in,
                            segment.fade_out,
                            pointer_time,
                            FADE_RESET_MIN_PX * secs_per_pixel,
                        )
                    })
                else {
                    return false;
                };
                let changed = self.edit(
                    |timeline| {
                        let Some(segment) = timeline.audio_segments.get_mut(index) else {
                            return false;
                        };
                        if fade_in {
                            segment.fade_in = 0.;
                        } else {
                            segment.fade_out = 0.;
                        }
                        true
                    },
                    window,
                    cx,
                );
                if changed {
                    self.note_edit("fade-reset", Some(kind));
                }
                changed
            }
            _ => return false,
        };
        if changed {
            self.set_selection(selection, cx);
        }
        changed
    }

    fn edit(
        &mut self,
        change: impl FnOnce(&mut TimelineConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.edit_timeline_project(
            |project| {
                let Some(timeline) = project.timeline.as_mut() else {
                    return false;
                };
                change(timeline)
            },
            window,
            cx,
        )
    }

    pub(crate) fn edit_timeline_project(
        &mut self,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.end_field_edit(cx);
        self.close_color_picker(cx);
        self.dismiss_frame_controls(cx);
        if !change(&mut self.project) {
            return false;
        }
        self.set_selection(None, cx);
        self.project_changed(window, cx);
        true
    }

    /// One line per *committed* edit, at `info`, for the same reason
    /// `note_transform` exists: a drag's arithmetic is only checkable end to
    /// end if the numbers come out of the running app. Intermediate drag
    /// frames log at `debug`; the line below is the settled one.
    pub(crate) fn note_edit(&self, reason: &'static str, track: Option<TrackKind>) {
        let timeline = self.project.timeline.as_ref();
        // The affected track's boxes, four decimals, so a scripted drag's
        // predicted seconds can be checked against what actually landed.
        let bounds = track.map(|track| {
            if track == TrackKind::Clip {
                timeline.map_or_else(String::new, |timeline| {
                    timeline
                        .segments
                        .iter()
                        .map(|segment| format!("{:.4}..{:.4}", segment.start, segment.end))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
            } else {
                self.timeline
                    .segments(track)
                    .iter()
                    .map(|segment| format!("{:.4}..{:.4}", segment.start, segment.end))
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        });
        tracing::info!(
            reason,
            track = ?track,
            bounds,
            clips = timeline.map_or(0, |timeline| timeline.segments.len()),
            zoom = timeline.map_or(0, |timeline| timeline.zoom_segments.len()),
            total = format!("{:.4}", self.timeline.total_duration),
            selection = ?self.selection.as_ref().map(|selection| (selection.track, selection.indices.clone())),
            undo = self.history.can_undo(),
            redo = self.history.can_redo(),
            "timeline edit"
        );
    }

    pub(crate) fn project_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A marquee group holds segment indices, which any edit can shift.
        self.range.group.clear();
        self.project_changed_inner(true, window, cx);
    }

    /// [`Self::project_changed`] for edits that cannot change the drawn
    /// timeline model.
    ///
    /// [`crate::editor_timeline::TimelineModel::build`] reads segment arrays,
    /// track enabled flags, overlay order, audio levels, and whether a camera
    /// exists; [`crate::editor_timeline::TrackLanes::from_project`] reads the
    /// same segment and track state. Neither reads the frame, background
    /// styling, camera geometry, cursor styling, caption/keyboard styling, or
    /// color correction, so edits to those fields can skip the rebuild.
    ///
    /// The frame text fields, the classified background/camera/cursor/
    /// caption/keyboard sliders, color-grade sliders, and animated-gradient
    /// parameter/stop/add/remove/reset edits call this. Audio levels, clip
    /// volume, panel sliders, animated-gradient preset selection, and any edit
    /// that touches a field the timeline model or lanes read still go through
    /// [`Self::project_changed`].
    pub(crate) fn project_changed_without_timeline(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_changed_inner(false, window, cx);
    }

    fn project_changed_inner(
        &mut self,
        rebuild_timeline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_ready() {
            return;
        }
        self.keep_edit_under_look_preview();
        self.synchronize_caption_track(false);
        self.history.record(&self.project);
        self.transcript.dirty = true;
        self.style_presets.close_menu();
        if rebuild_timeline {
            self.rebuild_edited_timeline(cx);
        } else {
            self.dismiss_transient_menus();
        }
        self.publish_project();
        self.schedule_save(window, cx);
        cx.notify();
        window.refresh();
    }

    pub(crate) fn project_changed_live(&mut self, cx: &mut Context<Self>) {
        if !self.project_ready() {
            return;
        }
        crate::library::release_fresh_blank(&self.project_path, cx);
        self.keep_edit_under_look_preview();
        self.synchronize_caption_track(false);
        self.history.record(&self.project);
        self.transcript.dirty = true;
        self.publish_project();
        cx.notify();
    }

    /// Swaps refined word times into the project and into every undo entry
    /// they apply to, so the refinement is not an undo step of its own and
    /// undoing an earlier edit keeps the refined times.
    pub(crate) fn land_caption_refinement(
        &mut self,
        refined: &crate::transcription::RefinedCaptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_ready() {
            return;
        }
        if self.keep_edit_under_look_preview() {
            self.publish_project();
        }
        let durations = self.clip_display_durations.clone();
        let removed_takes = self
            .project
            .timeline
            .as_ref()
            .map(|timeline| self.history.removed_takes(timeline))
            .unwrap_or_default();
        let energy = self.transcript.energy.clone();
        let mut landing = crate::transcript::RefinementLanding::new(
            refined,
            &durations,
            &removed_takes,
            energy.as_deref(),
        );
        let moves_cuts = landing
            .land(&mut self.project.clone())
            .is_some_and(|moved| moved > 0);
        if moves_cuts {
            self.end_field_edit(cx);
            self.close_color_picker(cx);
            self.dismiss_frame_controls(cx);
            self.canvas_mouse_up(window, cx);
            self.end_timeline_gesture(window, cx);
        }
        let landed = landing.land(&mut self.project);
        self.history.amend_all(|entry| {
            landing.land(entry);
        });
        let Some(moved_cuts) = landed else {
            return;
        };
        self.caption_sync_signature = self.caption_projection_signature();
        self.transcript.dirty = true;
        if moved_cuts > 0 {
            self.transcript.selection = None;
            self.transcript.hovered_cut = None;
            self.set_selection(None, cx);
            self.canvas_selection = None;
            self.rebuild_timeline();
            self.note_edit("caption-refinement", Some(TrackKind::Clip));
        }
        self.publish_project();
        self.schedule_save(window, cx);
        cx.notify();
        window.refresh();
    }

    fn synchronize_caption_track(&mut self, force: bool) {
        let signature = self.caption_projection_signature();
        if !force && self.caption_sync_signature == signature {
            return;
        }
        let selected = self
            .selection
            .as_ref()
            .filter(|selection| !force && selection.track == TrackKind::Caption)
            .and_then(|selection| {
                let tracks = &self.project.timeline.as_ref()?.caption_segments;
                selection
                    .indices
                    .iter()
                    .map(|&index| Some(tracks.get(index)?.id.clone()))
                    .collect::<Option<Vec<_>>>()
            });
        cap_project::synchronize_captions(&mut self.project, &self.clip_display_durations);
        if let (Some(ids), Some(selection), Some(timeline)) =
            (selected, &mut self.selection, &self.project.timeline)
        {
            selection.indices = ids
                .iter()
                .filter_map(|id| {
                    timeline
                        .caption_segments
                        .iter()
                        .position(|track| &track.id == id)
                })
                .collect();
            if selection.indices.is_empty() {
                self.selection = None;
            }
        }
        self.caption_sync_signature = self.caption_projection_signature();
    }

    fn caption_projection_signature(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};

        let captions = self.project.captions.as_ref()?;
        let timeline = self.project.timeline.as_ref()?;
        let mut hasher = std::hash::DefaultHasher::new();
        captions.source_timed.hash(&mut hasher);
        for segment in &captions.segments {
            segment.id.hash(&mut hasher);
            segment.start.to_bits().hash(&mut hasher);
            segment.end.to_bits().hash(&mut hasher);
            segment.text.hash(&mut hasher);
            for word in &segment.words {
                word.text.hash(&mut hasher);
                word.start.to_bits().hash(&mut hasher);
                word.end.to_bits().hash(&mut hasher);
            }
        }
        if timeline
            .caption_segments
            .iter()
            .any(|track| track.display_offsets.is_some())
        {
            timeline.duration().to_bits().hash(&mut hasher);
        }
        for segment in &timeline.caption_segments {
            if let Some(offset) = segment.display_offsets {
                offset.clip_index.hash(&mut hasher);
                segment.id.hash(&mut hasher);
                offset.left.to_bits().hash(&mut hasher);
                offset.right.to_bits().hash(&mut hasher);
            }
        }
        for segment in &timeline.segments {
            segment.start.to_bits().hash(&mut hasher);
            segment.end.to_bits().hash(&mut hasher);
            segment.timescale.to_bits().hash(&mut hasher);
            segment.recording_clip.hash(&mut hasher);
        }
        for transition in &timeline.transitions {
            transition.segment_index.hash(&mut hasher);
            format!("{:?}", transition.kind).hash(&mut hasher);
            transition.duration.to_bits().hash(&mut hasher);
        }
        for (start, end) in timeline.hold_windows() {
            start.to_bits().hash(&mut hasher);
            end.to_bits().hash(&mut hasher);
        }
        Some(hasher.finish())
    }

    /// The renderer half. `frameNumberToRender` is `previewTime ??
    /// playbackTime` (`Editor.tsx:515-519`), floored into a frame number, and
    /// the re-render is skipped while playing exactly as `emitRenderFrame`'s
    /// `if (!editorState.playing)` gate does (`:493`).
    pub(crate) fn publish_project(&self) {
        if !self.project_ready() {
            return;
        }
        let Some(instance) = &self.instance else {
            return;
        };
        let mut config = self.project.clone();
        config.screen_enhancement = self.preview_screen_enhancement();
        self.preview_clip_transition(&mut config);
        instance.project_config.0.send(config).ok();
        if !self.playing {
            let time = self.view.preview_time.unwrap_or(self.playhead).max(0.0);
            request_frame(
                instance,
                (time * EDITOR_PREVIEW_FPS as f64).floor() as u32,
                self.preview_resolution(),
            );
        }
    }

    /// The disk half: restart the 250ms timer, then write on the background
    /// executor. A later edit drops this task, which is `clearTimeout` plus a
    /// fresh `setTimeout`.
    pub(crate) fn schedule_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.schedule_save_inner(true, window, cx);
    }

    fn schedule_save_inner(
        &mut self,
        release_fresh_blank: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_ready() {
            return;
        }
        if release_fresh_blank {
            crate::library::release_fresh_blank(&self.project_path, cx);
        }
        // A hovered look is never saved.
        if self.keep_edit_under_look_preview() {
            self.publish_project();
        }
        self.pending_save.borrow_mut().queue(self.project.clone());
        let pending = self.pending_save.clone();
        self.save_task = Some(cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(PROJECT_SAVE_DEBOUNCE).await;
            let Some(save) = pending.borrow().snapshot() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { save.write() })
                .await;
            pending.borrow_mut().complete(result);
        }));
    }

    // -- Editing: undo and redo ----------------------------------------------

    /// `projectHistory.undo()` -- reconcile the previous snapshot back over the
    /// store. The playhead is not moved and the selection is not restored;
    /// neither is in the snapshot (`editorState` is a separate store).
    /// An undo or redo while the Presets menu is open changes which look the
    /// project wears; the menu's outline follows it.
    fn refresh_presets_menu_look(&mut self) {
        if let Some(menu) = self.presets_menu.as_mut() {
            menu.current_look = crate::looks::current_look(&self.project);
        }
    }

    pub(crate) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A previewed look is not part of history: put the real project back
        // first so the step applies to it and nothing restores over it later.
        self.end_look_preview(cx);
        self.close_frame_controls(window, cx);
        self.end_field_edit(cx);
        self.close_color_picker(cx);
        self.canvas_mouse_up(window, cx);
        self.end_timeline_gesture(window, cx);
        let Some(config) = self.history.undo().cloned() else {
            return;
        };
        self.apply_history(config, window, cx);
        self.refresh_presets_menu_look();
        self.note_edit("undo", None);
    }

    pub(crate) fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_look_preview(cx);
        self.close_frame_controls(window, cx);
        self.end_field_edit(cx);
        self.close_color_picker(cx);
        self.canvas_mouse_up(window, cx);
        self.end_timeline_gesture(window, cx);
        let Some(config) = self.history.redo().cloned() else {
            return;
        };
        self.apply_history(config, window, cx);
        self.refresh_presets_menu_look();
        self.note_edit("redo", None);
    }

    /// The `ignoreNext` half of `move()`: applying a history entry must not
    /// push a new one, so this deliberately skips `history.record`.
    fn apply_history(
        &mut self,
        config: ProjectConfiguration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.style_target = None;
        self.sidebar.menu = None;
        self.text_menu = None;
        self.style_presets.close_menu();
        self.selection = None;
        self.range.group.clear();
        self.sidebar.image_asset_status = None;
        self.canvas_selection = None;
        self.canvas_drag = None;
        self.canvas_drag_rect = None;
        self.canvas_drag_camera_rect = None;
        self.canvas_overlay_rect = None;
        self.snap_guides.clear();
        self.shape_drag = None;
        self.shape_hover = None;
        let previous_animated_gradient = self.animated_gradient_config().cloned();
        let animated_background_changed = self.animated_gradient_config()
            != match &config.background.source {
                cap_project::BackgroundSource::AnimatedGradient { config } => Some(config),
                _ => None,
            }
            || crate::editor_sidebar::is_none_background(&self.project)
                != crate::editor_sidebar::is_none_background(&config);
        self.project = config;
        // History holds the project, not the row flags, and these two rows
        // show exactly when their overlay renders.
        let restored = TrackLanes::from_project(&self.project, self.has_camera);
        self.tracks.caption = restored.caption;
        self.tracks.keyboard = restored.keyboard;
        self.synchronize_caption_track(false);
        self.transcript.dirty = true;
        self.transcript.selection = None;
        self.transcript.hovered_cut = None;
        self.rebuild_edited_timeline(cx);
        if self.animated_gradient_config().is_some() {
            self.sidebar.source_tab = crate::editor_sidebar::initial_source_tab(&self.project);
        } else {
            self.sync_background_source_tab();
        }
        self.publish_project();
        self.schedule_save(window, cx);
        if animated_background_changed {
            self.remember_animated_gradient_selection(previous_animated_gradient, window, cx);
        }
        // A segment the undo removed must not stay selected.
        if let Some(selection) = &self.selection
            && let Some(timeline) = self.project.timeline.as_ref()
        {
            let count = edits::segment_count(timeline, selection.track);
            if selection.indices.iter().any(|index| *index >= count) {
                self.selection = None;
            }
        }
        cx.notify();
        window.refresh();
    }

    pub fn set_error(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        tracing::error!(path = %self.project_path.display(), "editor project failed to open: {message}");
        self.cancel_preparing();
        self.state = LoadState::Failed(message);
        cx.notify();
        window.refresh();
    }

    // The two seams the config-sidebar unit reads. Unused here by design: this
    // unit owns the selection, the next one routes on it.
    #[allow(dead_code)]
    /// The timeline selection, for the config sidebar's context-sensitive
    /// panels. `editorState.timeline.selection` is what `ConfigSidebar` reads
    /// to decide whether it is showing the project's settings or a selected
    /// segment's, and the sidebar unit reads it from here.
    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    fn visual_ready(&self) -> bool {
        self.project_ready()
            && self.latest_frame.is_some()
            && self.preparing_consumer.is_none()
            && self.ordinary_handoff_frame.is_none()
            && self.preparing_candidate_frame.is_none()
    }

    /// Whether the Style tab's rail is up: the preparing placeholder draws a
    /// rail of its own, and Clips and Transcript have none.
    pub(crate) fn sidebar_rail_shown(&self) -> bool {
        self.panel_tab() == crate::editor_side_panel::PanelTab::Style && self.visual_ready()
    }

    fn watch_saving_progress(project: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                let progress = cap_recording::recovery::studio_finalization_progress(&project);
                let keep_watching = this
                    .update(cx, |this, cx| {
                        let waiting =
                            !this.project_ready() && !matches!(this.state, LoadState::Failed(_));
                        let percent = progress
                            .filter(|_| waiting)
                            .map(crate::session::saving_percent);
                        if this.saving_percent != percent {
                            this.saving_percent = percent;
                            cx.notify();
                        }
                        waiting
                    })
                    .unwrap_or(false);
                if !keep_watching {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn project_ready(&self) -> bool {
        let engine_ready = self.instance.is_some();
        #[cfg(test)]
        let engine_ready = engine_ready || self.headless_editor;
        engine_ready && matches!(&self.state, LoadState::Ready(_))
    }

    #[allow(dead_code)]
    /// The live project config, for the units that render from it (the config
    /// sidebar's controls) or serialise it (export).
    pub fn project(&self) -> &ProjectConfiguration {
        &self.project
    }

    pub(crate) fn begin_preparing(&mut self, consumer: crate::editor_preparing::PreparingConsumer) {
        self.preparing_sequence = 0;
        #[cfg(debug_assertions)]
        {
            self.preparing_auto_played = false;
            self.preparing_frame_presented = false;
        }
        self.preparing_presentation = Some(Default::default());
        self.preparing_consumer = Some(consumer);
    }

    pub(crate) fn cancel_preparing(&mut self) {
        drop(self.preparing_consumer.take());
        if self.preparing_presentation.take().is_some() {
            self.playing = false;
            self.view.playing = false;
        }
        self.preparing_seed = None;
        self.ordinary_handoff_frame = None;
    }

    pub(crate) fn finish_preparing(
        &mut self,
        joined: &crate::editor_preparing::PreparingJoined,
    ) -> bool {
        if !self
            .preparing_consumer
            .as_ref()
            .is_some_and(|consumer| joined.matches(consumer))
        {
            return false;
        }
        if let Some(presentation) = &mut self.preparing_presentation {
            if let Some(exit) = &joined.exit
                && let Some(sequence) = exit.snapshot.sequence.checked_add(2)
            {
                presentation.apply(
                    sequence,
                    exit.snapshot.progress.clone(),
                    exit.snapshot.playback,
                );
            }
            presentation.handoff();
            self.playhead = presentation.playback.playhead_seconds;
            self.view.playhead = self.playhead;
            self.playing = false;
            self.view.playing = false;
        }
        drop(self.preparing_consumer.take());
        true
    }

    fn preparing_transport_active(&self) -> bool {
        self.preparing_consumer.is_some()
            && self
                .instance
                .as_ref()
                .and_then(|instance| instance.preparing_adoption())
                .is_none_or(|adoption| !adoption.is_owner())
    }

    fn preparing_controls_ready(&self) -> bool {
        self.preparing_consumer
            .as_ref()
            .is_some_and(|consumer| consumer.can_command())
            && self
                .preparing_presentation
                .as_ref()
                .is_some_and(|presentation| presentation.controls_ready())
    }

    fn preparing_command(&self, seek: Option<f64>, playing: Option<bool>) -> bool {
        self.preparing_consumer.as_ref().is_some_and(|consumer| {
            consumer.command(crate::editor_preparing::PreparingCommand { seek, playing })
        })
    }

    pub(crate) fn preparing_progress_arrived(
        &mut self,
        update: crate::editor_preparing::PreparingUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (self.project_ready() && !self.preparing_transport_active())
            || !self
                .preparing_consumer
                .as_ref()
                .is_some_and(|consumer| consumer.accepts_status(&update))
        {
            return;
        }
        let Some(presentation) = &mut self.preparing_presentation else {
            return;
        };
        let previous_playback = presentation.playback;
        if !presentation.apply(update.sequence, update.progress, update.playback) {
            return;
        }
        if previous_playback.playing != presentation.playback.playing
            || previous_playback.buffering != presentation.playback.buffering
        {
            tracing::debug!(
                playing = presentation.playback.playing,
                buffering = presentation.playback.buffering,
                playhead = presentation.playback.playhead_seconds,
                playable_until = presentation.progress.playable_until,
                "GPUI preparing playback state"
            );
        }
        let initial_duration = self.total <= 0.0;
        self.total = presentation.progress.total_duration.unwrap_or(0.0);
        self.playhead = presentation.playback.playhead_seconds;
        self.playing = presentation.playback.playing;
        self.view.playhead = self.playhead;
        self.view.playing = self.playing;
        if !self
            .preparing_seed
            .as_ref()
            .is_some_and(|seed| Arc::ptr_eq(seed, &update.seed))
        {
            self.has_camera = update.seed.has_camera;
            self.multiple_clips = update.seed.multiple_clips;
            self.timeline =
                TimelineModel::build(&update.seed.project, self.has_camera, self.multiple_clips);
            self.name_input.update(cx, |input, cx| {
                input.set_text(update.seed.pretty_name.clone(), cx)
            });
            self.preparing_seed = Some(update.seed);
        }
        if initial_duration && self.total > 0.0 {
            self.view.transform = Transform::initial(self.total);
            self.fitted = false;
        }
        if self.preparing_sequence > 0 {
            presentation.progress.preview_available = true;
        }
        #[cfg(debug_assertions)]
        self.drive_auto_preparing_playback(window, cx);
        self.retry_preparing_candidate(window, cx);
        cx.notify();
        window.refresh();
    }

    pub(crate) fn initial_frame_number(&self) -> u32 {
        self.preparing_presentation.as_ref().map_or(
            (self.playhead * f64::from(EDITOR_PREVIEW_FPS)).round() as u32,
            |presentation| presentation.handoff_frame(self.total_duration(), EDITOR_PREVIEW_FPS),
        )
    }

    pub(crate) fn preparing_frame_arrived(
        &mut self,
        epoch: &crate::editor_preparing::PreparingEpoch,
        identity: &cap_recording::recovery::PreparingStudioIdentity,
        sequence: u64,
        frame: EditorFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (self.project_ready() && !self.preparing_transport_active())
            || self.preparing_candidate_frame.is_some()
            || sequence <= self.preparing_sequence
            || !self
                .preparing_consumer
                .as_ref()
                .is_some_and(|consumer| consumer.accepts(epoch, identity))
        {
            return;
        }
        self.preparing_sequence = sequence;
        if let Some(presentation) = &mut self.preparing_presentation {
            presentation.progress.preview_available = true;
        }
        self.display_frame(frame, false, window, cx);
        let epoch = epoch.clone();
        let identity = identity.clone();
        cx.on_next_frame(window, move |this, window, cx| {
            tracing::info!("Preparing composed frame reached presentation cycle");
            if !this
                .preparing_consumer
                .as_ref()
                .is_some_and(|consumer| consumer.accepts(&epoch, &identity))
            {
                return;
            }
            #[cfg(debug_assertions)]
            {
                this.preparing_frame_presented = true;
                this.drive_auto_preparing_playback(window, cx);
            }
            #[cfg(not(debug_assertions))]
            let _ = (window, cx);
        });
        window.refresh();
    }

    #[cfg(debug_assertions)]
    fn drive_auto_preparing_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing_auto_played
            || !self.preparing_frame_presented
            || !self.preparing_controls_ready()
            || !std::env::var("CAP_GPUI_AUTO_PREPARING_PLAY").is_ok_and(|value| value == "1")
        {
            return;
        }
        self.preparing_auto_played = true;
        tracing::info!("auto preparing playback requested");
        self.toggle_play(window, cx);
    }

    pub(crate) fn is_instance(&self, instance: &Arc<EditorInstance>) -> bool {
        self.instance
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, instance))
    }

    pub(crate) fn holds_instance(&self, instance: &std::sync::Weak<EditorInstance>) -> bool {
        self.instance
            .as_ref()
            .is_some_and(|current| std::ptr::eq(Arc::as_ptr(current), instance.as_ptr()))
    }

    fn retry_preparing_candidate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing_retry_pending {
            return;
        }
        let Some(instance) = self
            .instance
            .as_ref()
            .filter(|instance| {
                instance
                    .preparing_adoption()
                    .is_some_and(|adoption| adoption.invalidated())
            })
            .cloned()
        else {
            return;
        };
        let Some(handle) = window.window_handle().downcast::<Self>() else {
            return;
        };
        self.preparing_retry_pending = true;
        self.preparing_candidate_frame = None;
        let path = self.project_path.clone();
        cx.defer(move |cx| crate::app_windows::retry_preparing_editor(path, handle, instance, cx));
    }

    pub fn set_instance(&mut self, instance: Arc<EditorInstance>) {
        self.initial_timeline_rows = Some(self.timeline.rows.len());
        self.preparing_retry_pending = false;
        self.preparing_candidate_frame = None;
        self.ordinary_handoff_frame = self
            .preparing_presentation
            .as_ref()
            .map(|_| self.initial_frame_number());
        if instance.preparing_adoption().is_some() {
            self.ordinary_handoff_frame = None;
        }
        instance.set_preview_speed(self.preview_speed);
        // A restored Enhance toggle reaches the renderer before its first
        // frame, not only once something publishes the project.
        let enhancement = self.preview_screen_enhancement();
        instance
            .project_config
            .0
            .send_modify(|config| config.screen_enhancement = enhancement);
        self.instance = Some(instance);
    }

    fn preview_screen_enhancement(&self) -> cap_project::ScreenEnhancement {
        if self.preview_enhance {
            cap_project::ScreenEnhancement::on()
        } else {
            cap_project::ScreenEnhancement::default()
        }
    }

    pub(crate) fn hold_project(&mut self, project: crate::library::ProjectOpenInEditor) {
        self.open_project = Some(project);
    }

    /// Every way an editor window goes away takes its engine first: closing,
    /// reloading after an import, and the editor's own Delete.
    pub fn take_instance(&mut self) -> Option<Arc<EditorInstance>> {
        self.reset_voiceover();
        self.mask_drag = None;
        self.quick_tool = None;
        self.open_project = None;
        self.instance.take()
    }

    pub(crate) fn unused_media_request(&self) -> Option<crate::unused_media::Request> {
        let instance = self.instance.as_ref()?;
        let blank = instance
            .meta()
            .studio_meta()
            .is_some_and(|studio| studio.is_blank());
        crate::unused_media::Request::new(&self.project, &instance.recordings, blank)
    }

    pub fn timeline_transform(&self) -> Transform {
        self.view.transform
    }

    pub fn restore_timeline_transform(&mut self, transform: Transform) {
        self.restore_transform = Some(transform);
    }

    /// Hand the window its transport, the pump's counters, and the duration
    /// the engine will actually stop at.
    pub fn set_transport(
        &mut self,
        transport: TransportHandle,
        stats: Arc<PumpStats>,
        total: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The render device exists by now, so a software fallback has been
        // noted and an unchosen default can step down to Half.
        self.preview_quality = crate::store::GeneralSettings::load().editor_preview_quality;
        transport.set_resolution(self.preview_resolution());
        self.transport = Some(transport);
        self.stats = Some(stats);
        if total > 0.0 {
            self.total = total;
        }
        let initial_frame = self.initial_frame_number();
        self.ordinary_handoff_frame = self.preparing_presentation.as_ref().map(|_| initial_frame);
        self.playhead = self.preparing_presentation.as_ref().map_or(
            f64::from(initial_frame) / f64::from(EDITOR_PREVIEW_FPS),
            |presentation| {
                presentation
                    .playback
                    .playhead_seconds
                    .clamp(0.0, self.total_duration())
            },
        );
        self.view.playhead = self.playhead;
        if let Some(instance) = &self.instance {
            if instance.preparing_adoption().is_some() {
                self.ordinary_handoff_frame = None;
                let instance = instance.clone();
                let resolution = self.preview_resolution();
                gpui_tokio::Tokio::spawn(cx, async move {
                    match instance
                        .start_preparing_handoff(EDITOR_PREVIEW_FPS, resolution)
                        .await
                    {
                        Ok(true) => {}
                        _ => request_frame(&instance, initial_frame, resolution),
                    }
                })
                .detach();
            } else {
                request_frame(instance, initial_frame, self.preview_resolution());
            }
        }
        cx.notify();
        window.refresh();
    }

    // -- Transport -----------------------------------------------------------

    /// `isAtEnd()` (`Player.tsx:156-159`): `total > 0 && total - playbackTime
    /// <= 0.1`.
    fn is_at_end(&self) -> bool {
        is_at_end(self.total, self.playhead)
    }

    pub(crate) fn total_duration(&self) -> f64 {
        let committed = if self.total > 0.0 {
            self.total
        } else {
            self.summary().map_or(0.0, |summary| summary.duration)
        };
        self.voiceover_range()
            .map_or(committed, |(_, end, _, _)| committed.max(end))
    }

    fn reveal_audio_lane(&self, lane: u32) {
        let index = self
            .timeline
            .rows
            .iter()
            .position(|row| row.kind == TrackKind::Audio && row.lane == lane)
            .unwrap_or(self.timeline.rows.len());
        let height = self.timeline.track_height();
        let top = index as f32 * (height + TRACK_ROW_GAP);
        let visible = f32::from(self.timeline_scroll.bounds().size.height);
        let offset = self.timeline_scroll.offset();
        if visible >= height {
            let y = (-f32::from(offset.y)).clamp(top + height - visible, top);
            self.timeline_scroll.set_offset(point(offset.x, px(-y)));
        }
    }

    fn update_voiceover_timeline(&mut self, end: f64, lane: u32, cx: &mut Context<Self>) {
        if end > self.total {
            self.playhead = end;
            self.view.playhead = end;
            let transform = &mut self.view.transform;
            if end > transform.position + transform.zoom * 0.85 {
                transform.set_position(end - transform.zoom * 0.85, end);
            }
        }
        self.reveal_audio_lane(lane);
        self.invalidate_hover_chrome(cx);
    }

    /// A playhead position off `on_state_change`, drained on the main thread.
    ///
    /// This is the whole live-playhead path: the engine emits
    /// `PlaybackEvent::Frame(n)`, `EditorInstance` turns it into
    /// `modify_and_emit_state(|s| s.playhead_position = n)`
    /// (`editor_instance.rs:476-482`), and the frontend's equivalent of this
    /// is `setEditorState("playbackTime", payload.playhead_position / FPS)`
    /// (`Editor.tsx:482-486`).
    pub fn playhead_changed(&mut self, frame: u32, window: &mut Window, cx: &mut Context<Self>) {
        let next = frame_seconds(frame);
        if self
            .voiceover_range()
            .is_some_and(|(_, end, _, _)| end > self.total)
        {
            return;
        }
        if (next - self.playhead).abs() < f64::EPSILON {
            return;
        }
        self.playhead = next;
        self.view.playhead = next;
        self.view.playing = self.playing;
        if self.playing && frame > self.playhead_epoch_start {
            // The first sample past the epoch's start frame is what proves
            // the engine is live. Samples *at* the start frame are the play
            // command's own seek echo and the engine's first tick -- both can
            // arrive long before frames actually flow, and anchoring the
            // extrapolation on them would re-create the jump.
            if !self.playhead_epoch_live {
                self.voiceover_frame(next, cx);
            }
            self.playhead_epoch_live = true;
        }

        // `createEffect(() => { if (isAtEnd() && editorState.playing) {
        // commands.stopPlayback(); setEditorState("playing", false); } })`
        // (`Player.tsx:205-210`). The playhead is *not* rewound -- it stays at
        // the end, which is what makes the button show Play again and the next
        // press restart from 0.
        // `Play shot` stops itself at the shot's own end, the way the
        // end-of-media effect stops at the timeline's.
        if self.playing
            && let Some(until) = self.play_until
            && next >= until - 1. / f64::from(EDITOR_PREVIEW_FPS)
        {
            self.stop_playback(cx);
        }

        if self.playing
            && self.is_at_end()
            && !self.voiceover_open()
            && self
                .timeline
                .clips
                .last()
                .is_none_or(|clip| clip.end >= self.total)
        {
            self.stop_playback(cx);
        }

        self.last_playhead_redraw = Instant::now();
        self.invalidate_playback_chrome(window, cx);
        self.transcript_sync_active(true, cx);
    }

    /// The pause half of `handlePlayPauseClick`, also used by the end-of-media
    /// effect, by prev/next, and by the clips sidebar's import path
    /// (`ClipsSidebar.tsx:508-511`).
    pub(crate) fn stop_playback(&mut self, cx: &mut Context<Self>) {
        if self.playing {
            self.stop_voiceover_capture();
        }
        self.play_until = None;
        self.playback_follow.reset();
        if self.preparing_transport_active() {
            self.preparing_command(None, Some(false));
            return;
        }
        if let Some(transport) = &self.transport {
            transport.pause();
            if let Some(presentation) = &mut self.preparing_presentation {
                presentation.playback.playing = false;
            }
        }
        if self.playing {
            self.playing = false;
            self.view.playing = false;
            self.report_playback();
        }
        self.paused_requests = self
            .instance
            .as_ref()
            .map(|instance| instance.preview_tx.subscribe());
        self.schedule_sharp_preview(Duration::ZERO, cx);
        cx.notify();
    }

    /// The engine stopped without being asked -- end of timeline under a live
    /// seek, the warmup's no-frames abort, or an error. Without this the
    /// window would keep showing Pause over a dead engine until the user
    /// pressed it twice. Runs the ordinary pause path so `Desired` stays
    /// UI-owned and the run's stats still get reported.
    pub fn engine_stopped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing_transport_active() {
            self.retry_preparing_candidate(window, cx);
            return;
        }
        if !self.playing {
            return;
        }
        if self.voiceover_transport_ended(window, cx) {
            window.refresh();
            return;
        }
        tracing::info!("playback engine stopped on its own; resetting transport UI");
        self.stop_playback(cx);
        window.refresh();
    }

    fn start_playback(&mut self, from: f64, cx: &mut Context<Self>) {
        self.cancel_quick_tool(cx);
        let Some(transport) = &self.transport else {
            return;
        };
        self.ordinary_handoff_frame = None;
        self.preparing_presentation = None;
        self.preparing_seed = None;
        self.sharp_preview = None;
        self.playback_follow.reset();
        // `Math.floor(editorState.playbackTime * FPS)`.
        let frame = (from.max(0.0) * EDITOR_PREVIEW_FPS as f64).floor() as u32;
        transport.play_from_with_audio(frame, self.voiceover_playback_audio());
        self.playhead = from.max(0.0);
        self.view.playhead = self.playhead;
        // A new play epoch: `last_playhead_redraw` still points at the
        // previous epoch's final sample, so extrapolating from it would draw
        // the playhead ahead of where it stands and snap back when the
        // engine's first frame lands. Parked until `playhead_changed` applies
        // a sample from this epoch.
        self.playhead_epoch_live = false;
        self.playhead_epoch_start = frame;
        self.playing = true;
        self.view.playing = true;
        self.play_mark = self
            .stats
            .as_ref()
            .map(|stats| (Instant::now(), stats.snapshot()));
        // Playhead events land at the preview fps (`EDITOR_PREVIEW_FPS`,
        // 60Hz), and each one already repaints the timeline and transport
        // through `invalidate_playback_chrome`. The ticker exists for render
        // stalls: when frames stop arriving, it keeps the extrapolated
        // playhead line (`last_playhead_redraw` in the ruler render) gliding.
        // In steady state a tick that lands right after a playhead event
        // would be a duplicate rebuild of both sections, so it only notifies
        // once an event is overdue.
        self.playback_tick += 1;
        let generation = self.playback_tick;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        if this.playback_tick != generation || !this.playing {
                            return false;
                        }
                        if this.last_playhead_redraw.elapsed() < Duration::from_millis(15) {
                            return true;
                        }
                        this.invalidate_playhead_layer(cx);
                        this.invalidate_transport_clock(cx);
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The 3D panel's `Play shot`: start on the shot's first frame and stop on
    /// its last, so the move can be watched without scrubbing back.
    pub(crate) fn play_camera3d_shot(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((start, end)) = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.camera3d_segments.get(index))
            .map(|segment| {
                (
                    crate::editor_panels::camera3d_pose_seek_time(
                        segment,
                        false,
                        EDITOR_PREVIEW_FPS,
                    ),
                    segment.end,
                )
            })
        else {
            return;
        };
        if self.playing {
            self.stop_playback(cx);
        }
        self.start_playback(start, cx);
        self.play_until = Some(end);
        cx.notify();
    }

    /// The perf gate's line, emitted every time playback stops.
    fn report_playback(&mut self) {
        let (Some((started, before)), Some(stats)) = (self.play_mark.take(), self.stats.as_ref())
        else {
            return;
        };
        let elapsed = started.elapsed().as_secs_f64();
        let delta = stats.snapshot().since(before);
        tracing::info!("{}", delta.report(elapsed));
    }

    /// `handlePlayPauseClick` (`Player.tsx:212-233`), verbatim: at the end,
    /// restart from 0; playing, stop; otherwise seek to the playhead and go.
    pub fn toggle_play(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.blank_start_shown() {
            return;
        }
        if self.preparing_transport_active() {
            if self.preparing_controls_ready() {
                let seek = self.is_at_end().then_some(0.0);
                self.preparing_command(seek, Some(!self.playing));
            }
            return;
        }
        if self.ordinary_handoff_frame.is_some() {
            let at_end = self.is_at_end();
            let target = self
                .preparing_presentation
                .as_mut()
                .and_then(|presentation| presentation.toggle_handoff_playback(at_end));
            if let Some(target) = target {
                self.seek_to_time(target, cx);
            }
            cx.notify();
            return;
        }
        if self.is_at_end() {
            self.stop_playback(cx);
            self.start_playback(0.0, cx);
        } else if self.playing {
            self.stop_playback(cx);
        } else {
            let from = self.playhead;
            self.start_playback(from, cx);
        }
    }

    /// `seekPlayheadTo` (`Timeline/index.tsx:829-853`), minus the source's
    /// stop/seek/restart round trip: the driver live-seeks the running engine
    /// (`PlaybackHandle::seek`), so a scrub during playback holds the last
    /// picture for one decode instead of paying a warmup per tick.
    pub fn seek_to_time(&mut self, time: f64, cx: &mut Context<Self>) {
        if self.apply_seek(time) {
            self.transcript_sync_active(true, cx);
            cx.notify();
        }
    }

    pub(crate) fn play_range(&mut self, from: f64, until: f64, cx: &mut Context<Self>) {
        if self.playing {
            self.stop_playback(cx);
        }
        self.start_playback(from.max(0.0), cx);
        self.play_until = Some(until);
        cx.notify();
    }

    /// One pointer move of a ruler scrub. While paused, the playhead is read
    /// by the timeline, the transport clock and what the window itself renders
    /// (the canvas overlay, the clip popover), so this invalidates those the
    /// way [`Self::invalidate_playhead_chrome`] does instead of rebuilding the
    /// header, toolbar and sidebar on every move. The one sidebar reader is
    /// the 3D panel's "on the playhead" pose marker, which is only redrawn
    /// when it changes. Playing and handoff seeks keep the full invalidation.
    fn scrub_to_time(&mut self, time: f64, cx: &mut Context<Self>) {
        let poses = self.camera3d_poses_at_playhead();
        if !self.apply_seek(time) {
            return;
        }
        self.transcript_sync_active(true, cx);
        if self.playing || self.ordinary_handoff_frame.is_some() {
            cx.notify();
            return;
        }
        self.invalidate_playhead_chrome(cx);
        if self.camera3d_poses_at_playhead() != poses {
            self.sidebar_view.update(cx, |_, cx| cx.notify());
        }
    }

    fn camera3d_poses_at_playhead(&self) -> Vec<(usize, bool)> {
        crate::editor_panels::camera3d_poses_at(
            self.project
                .timeline
                .as_ref()
                .map(|timeline| timeline.camera3d_segments.as_slice())
                .unwrap_or(&[]),
            self.playhead_time(),
            EDITOR_PREVIEW_FPS,
        )
    }

    /// `seek_to_time` minus the invalidation. False when the seek went to the
    /// preparing transport, which redraws through its own events.
    fn apply_seek(&mut self, time: f64) -> bool {
        // Moving the playhead by hand ends any shot audition.
        self.play_until = None;
        if self.preparing_transport_active() {
            self.preparing_command(Some(time), None);
            return false;
        }
        let Some(transport) = &self.transport else {
            if let Some(target) = self
                .preparing_presentation
                .as_ref()
                .and_then(|presentation| presentation.seek_target(time, EDITOR_PREVIEW_FPS))
            {
                self.preparing_command(Some(target), None);
            }
            return false;
        };
        let time = time.clamp(0.0, self.total_duration());
        // `Math.round(newTime * FPS)` -- "round to nearest frame to prevent
        // off-by-one drift".
        let mut frame = (time * EDITOR_PREVIEW_FPS as f64).round() as u32;
        if self.ordinary_handoff_frame.is_some() {
            frame = frame.min(
                ((self.total_duration() * f64::from(EDITOR_PREVIEW_FPS)).ceil() as u32)
                    .saturating_sub(1),
            );
            self.ordinary_handoff_frame = Some(frame);
            if let Some(presentation) = &mut self.preparing_presentation {
                presentation.playback.playhead_seconds = time;
            }
        }
        if self.playing {
            // A live seek re-anchors the engine's clock at the target, and
            // the drawn line re-anchors with it: the engine's immediate
            // `Frame(target)` echo lands at exactly `playhead_epoch_start`,
            // and only a sample past it proves frames are flowing again (see
            // `playhead_extrapolation`).
            self.playhead_epoch_live = false;
            self.playhead_epoch_start = frame;
            transport.play_from_with_audio(frame, self.voiceover_playback_audio());
        } else {
            transport.seek(frame);
        }
        let time = seeked_playhead(time, frame, self.playing);
        self.playhead = time;
        self.view.playhead = time;
        self.view.playing = self.playing;
        true
    }

    /// The prev button (`Player.tsx:370-381`): stop, playhead to 0, and the
    /// timeline transform back to the start. **Not** a frame step -- neither
    /// transport button is one in the Tauri editor.
    pub fn jump_to_start(&mut self, cx: &mut Context<Self>) {
        if self.preparing_transport_active() && self.preparing_controls_ready() {
            self.preparing_command(Some(0.0), Some(false));
            return;
        }
        self.stop_playback(cx);
        self.seek_to_time(0.0, cx);
    }

    /// The next button (`Player.tsx:395-405`): stop, playhead to the end.
    pub fn jump_to_end(&mut self, cx: &mut Context<Self>) {
        if self.preparing_transport_active() && self.preparing_controls_ready() {
            if let Some(target) = self
                .preparing_presentation
                .as_ref()
                .and_then(|presentation| presentation.last_playable_frame_time(EDITOR_PREVIEW_FPS))
            {
                self.preparing_command(Some(target), Some(false));
            }
            return;
        }
        self.stop_playback(cx);
        let total = self.total_duration();
        self.seek_to_time(total, cx);
    }

    /// Harness only (`CAP_GPUI_AUTO_SEEK`, `CAP_GPUI_AUTO_PLAYBACK_TORTURE`):
    /// seek to a fraction along the timeline.
    ///
    /// It goes the long way round -- fraction to a window x, then through the
    /// same [`Self::time_at`] mapping a real click takes -- so the geometry is
    /// exercised too. Only gpui's event delivery is skipped, for the same
    /// reason as every other `CAP_GPUI_AUTO_*` hook: unprivileged synthetic
    /// clicks are dropped.
    pub fn seek_fraction(&mut self, fraction: f64, window: &mut Window, cx: &mut Context<Self>) {
        let viewport_width: f32 = window.viewport_size().width.into();
        let x = timeline::content_left()
            + timeline::content_width(viewport_width) * fraction.clamp(0.0, 1.0) as f32;
        let time = self.time_at(x, viewport_width);
        self.seek_to_time(time, cx);
    }

    /// Harness only (`CAP_GPUI_AUTO_FRAME_STATS`): redraws every frame for
    /// `seconds` and logs the intervals between frames, so background work
    /// can be checked for jank in the editor.
    pub fn measure_frame_times(
        &mut self,
        seconds: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = std::time::Instant::now();
        let refining = crate::transcription::ui_snapshot(&self.project_path).refining;
        tracing::info!(seconds, refining, "frame stats: start");
        self.frame_stats_tick(started, started, seconds, Vec::new(), window, cx);
    }

    fn frame_stats_tick(
        &mut self,
        started: std::time::Instant,
        last: std::time::Instant,
        seconds: f64,
        mut intervals: Vec<f64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        if last != started {
            intervals.push(now.duration_since(last).as_secs_f64() * 1000.0);
        }
        if now.duration_since(started).as_secs_f64() >= seconds {
            intervals.sort_by(f64::total_cmp);
            let at = |share: f64| {
                intervals
                    .get(((intervals.len() as f64 - 1.0) * share).round() as usize)
                    .copied()
                    .unwrap_or(0.0)
            };
            tracing::info!(
                frames = intervals.len(),
                p50_ms = format!("{:.2}", at(0.5)),
                p99_ms = format!("{:.2}", at(0.99)),
                max_ms = format!("{:.2}", at(1.0)),
                refining = crate::transcription::ui_snapshot(&self.project_path).refining,
                "frame stats"
            );
            return;
        }
        cx.on_next_frame(window, move |this, window, cx| {
            this.frame_stats_tick(started, now, seconds, intervals, window, cx);
        });
        cx.notify();
    }

    /// Harness only (`CAP_GPUI_AUTO_PLAYBACK`): stop and emit the run's
    /// numbers. Identical to pressing pause -- the report is emitted on every
    /// stop, this just guarantees one happens.
    pub fn stop_for_measurement(&mut self, cx: &mut Context<Self>) {
        self.stop_playback(cx);
    }

    pub(crate) fn has_waveforms(&self) -> (bool, bool) {
        let present = |tables: &[Arc<Vec<f32>>]| tables.iter().any(|peaks| !peaks.is_empty());
        (
            present(&self.timeline.mic_waveforms),
            present(&self.timeline.system_waveforms),
        )
    }

    pub(crate) fn has_imported_waveforms(&self) -> bool {
        !self.timeline.imported_waveforms.is_empty()
    }

    /// Every imported clip that can draw a waveform has its peak table, or its
    /// load finished without one (disabled, silent or undecodable files).
    pub(crate) fn imported_waveforms_settled(&self) -> bool {
        self.project_ready() && !self.imported_waveforms_stale && !self.imported_waveforms_loading
    }

    pub(crate) fn waveform_cache_stats(&self) -> crate::editor_timeline::WaveformPathStats {
        self.timeline.waveform_paths.stats()
    }

    pub(crate) fn bench_preview_canvas(&self, window: &Window) -> Option<[u32; 2]> {
        let frame = self.player_frame_rect.get()?.frame;
        let scale = window.scale_factor() * crate::editor_latency::backing_scale();
        let device = |length: Pixels| (f32::from(length) * scale).round() as u32;
        Some([device(frame.size.width), device(frame.size.height)])
    }

    pub(crate) fn bench_pump_snapshot(&self) -> Option<StatsSnapshot> {
        self.stats.as_ref().map(|stats| stats.snapshot())
    }

    pub(crate) fn bench_zoom_end_handle(
        &self,
        index: usize,
        viewport_width: f32,
    ) -> Option<(u32, f32)> {
        let segment = self.timeline.segments(TrackKind::Zoom).get(index)?;
        let content = timeline::content_width(viewport_width);
        let x = ((segment.end - self.view.transform.position) / self.secs_per_pixel(viewport_width))
            as f32
            - 2.;
        (2.0..content)
            .contains(&x)
            .then(|| (segment.lane, timeline::content_left() + x))
    }

    pub(crate) fn bench_zoom_segment(&self, index: usize) -> Option<(f64, f64)> {
        self.timeline
            .segments(TrackKind::Zoom)
            .get(index)
            .map(|segment| (segment.start, segment.end))
    }

    pub(crate) fn bench_zoom_count(&self) -> usize {
        self.timeline.segments(TrackKind::Zoom).len()
    }

    /// In memory only: a long session's keyboard lane and a word-timed
    /// transcript, plus one zoom to drag. Returns the zoom's index.
    pub(crate) fn bench_seed_segment_drag(
        &mut self,
        keystrokes: usize,
        captions: usize,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let total = self.total_duration();
        let timeline = self.project.timeline.as_mut()?;
        let key_step = total / keystrokes as f64;
        timeline.keyboard_segments = (0..keystrokes)
            .map(|index| cap_project::KeyboardTrackSegment {
                id: format!("bench-key-{index}"),
                start: index as f64 * key_step,
                end: (index as f64 + 0.8) * key_step,
                display_text: "⌘S".to_string(),
                keys: vec![
                    cap_project::KeyPressDisplay {
                        key: "Meta".to_string(),
                        time_offset: 0.,
                    },
                    cap_project::KeyPressDisplay {
                        key: "s".to_string(),
                        time_offset: 20.,
                    },
                ],
                fade_duration_override: None,
                position_override: None,
                color_override: None,
                background_color_override: None,
                font_size_override: None,
                uppercase_override: None,
            })
            .collect();
        let caption_step = total / captions as f64;
        timeline.caption_segments = (0..captions)
            .map(|index| {
                let start = index as f64 * caption_step;
                let word_step = caption_step * 0.08;
                cap_project::CaptionTrackSegment {
                    projected_clip: None,
                    display_offsets: None,
                    cleared_word_times: Vec::new(),
                    split_word_times: Vec::new(),
                    id: format!("bench-caption-{index}"),
                    start,
                    end: start + caption_step * 0.8,
                    text: format!("Caption line {index} with a handful of words"),
                    words: (0..10)
                        .map(|word| cap_project::CaptionWord {
                            text: format!("word{word}"),
                            start: (start + word as f64 * word_step) as f32,
                            end: (start + (word as f64 + 0.9) * word_step) as f32,
                        })
                        .collect(),
                    fade_duration_override: None,
                    linger_duration_override: None,
                    position_override: None,
                    color_override: None,
                    background_color_override: None,
                    font_size_override: None,
                }
            })
            .collect();
        timeline.zoom_segments.clear();
        let index = edits::insert_zoom_segment(timeline, total * 0.4, total * 0.45, 1.5);
        self.rebuild_timeline();
        cx.notify();
        Some(index)
    }

    pub(crate) fn bench_zoom_to(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let total = self.total_duration();
        self.view
            .transform
            .update_zoom(seconds, self.playhead, total);
        cx.notify();
    }

    /// The pointer moving onto a timeline lane, as the row's hover handler
    /// reports it.
    pub(crate) fn bench_hover_lane(
        &mut self,
        lane: TrackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_hovered_track(Some(lane), window, cx);
    }

    fn capture_playback_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visual_ready() {
            let key = &event.keystroke;
            let close = (key.key == "w" && (key.modifiers.platform || key.modifiers.control))
                || (key.key == "f4" && key.modifiers.alt);
            if !close {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.voiceover_open() {
            self.voiceover_key(event, window, cx);
            return;
        }
        if !is_playback_shortcut(
            &event.keystroke,
            ui::text_input_has_focus(window, cx),
            self.sidebar.menu.is_some() || self.toolbar_menu.is_some(),
        ) {
            return;
        }
        // Focused GPUI buttons arm a second click on key-up unless Space is
        // consumed before their key-down listener runs.
        window.prevent_default();
        cx.stop_propagation();
        if !event.is_held {
            self.toggle_play(window, cx);
        }
    }

    /// The editor's key bindings live in `useEditorShortcuts`
    /// (`Player.tsx:236-286`): `Space` play/pause, `S` split (E4's) and
    /// `Mod+=` / `Mod+-` zoom. `Mod` is Cmd-or-Ctrl
    /// (`useEditorShortcuts.ts:10`) and `e.repeat` is ignored there
    /// (`:42`) as `is_held` is here.
    fn on_key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visual_ready() {
            return;
        }
        self.on_ready_key(event, window, cx);
    }

    fn on_ready_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.frame_controls.is_open() && event.keystroke.key == "escape" {
            self.close_frame_controls(window, cx);
            cx.stop_propagation();
            return;
        }
        // Crop mode first. It takes Escape and the four arrows and lets
        // **everything else through**, which is what the source does: the
        // dialog is a Kobalte modal but `useEditorShortcuts` and the
        // timeline's own listener are both bound on `document`, and Kobalte
        // does not stop key events reaching them. So Space still plays, `S`
        // still toggles the scissors and Backspace still deletes the timeline
        // selection with the cropper open. See the README.
        if self.crop.is_some() {
            // gpui delivers AppKit's key repeat; the cropper's own rAF ticker
            // owns repetition (`Cropper.tsx:1019-1022`), so a repeat must not
            // double-apply.
            if event.is_held {
                if crate::editor_crop::is_nudge_key(event.keystroke.key.as_str()).is_some() {
                    cx.stop_propagation();
                }
                return;
            }
            if self.crop_key_down(event, window, cx) {
                cx.stop_propagation();
                window.refresh();
                return;
            }
        }

        if self.quick_tool.is_some() && event.keystroke.key == "escape" {
            self.cancel_quick_tool(cx);
            cx.stop_propagation();
            return;
        }

        if event.keystroke.key == "escape" && !event.is_held && self.cancel_clip_body(cx) {
            cx.stop_propagation();
            return;
        }

        if self.lane_reorder.is_some() && event.keystroke.key == "escape" && !event.is_held {
            self.cancel_lane_reorder(cx);
            cx.stop_propagation();
            return;
        }

        // The canvas arrow-key nudge is scoped outside `useEditorShortcuts`
        // precisely so held keys repeat (`CanvasElementsOverlay.tsx:561-565`),
        // so it is the one editor shortcut that runs on a repeat.
        if (self.shape_tool.is_some() || self.shape_tool_menu)
            && event.keystroke.key == "escape"
            && !event.is_held
        {
            self.arm_shape_tool(None, cx);
            cx.stop_propagation();
            window.refresh();
            return;
        }
        if !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !ui::text_input_has_focus(window, cx)
            && self.canvas_overlay_visible()
            && self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.track == TrackKind::Shape)
        {
            let direction = match event.keystroke.key.as_str() {
                "left" => Some((-1., 0.)),
                "right" => Some((1., 0.)),
                "up" => Some((0., -1.)),
                "down" => Some((0., 1.)),
                _ => None,
            };
            if let Some(direction) = direction
                && self.shape_nudge(direction, event.keystroke.modifiers.shift, window, cx)
            {
                cx.stop_propagation();
                window.refresh();
                return;
            }
        }
        if !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !ui::text_input_has_focus(window, cx)
            && self.canvas_selection.is_some()
        {
            let key = event.keystroke.key.as_str();
            if key == "escape" && !event.is_held {
                self.canvas_selection = None;
                cx.stop_propagation();
                cx.notify();
                window.refresh();
                return;
            }
            let direction = match key {
                "left" => Some((-1., 0.)),
                "right" => Some((1., 0.)),
                "up" => Some((0., -1.)),
                "down" => Some((0., 1.)),
                _ => None,
            };
            if let Some(direction) = direction
                && self.canvas_nudge(direction, event.keystroke.modifiers.shift, window, cx)
            {
                cx.stop_propagation();
                window.refresh();
                return;
            }
        }

        if event.is_held {
            return;
        }
        // `useEditorShortcuts`' scope gate (`Player.tsx:236-245`) and the
        // timeline listener's own guard (`TL/index.tsx:960-966`): a focused
        // `input`/`textarea` suppresses every editor shortcut.
        //
        // Only the *bare* keys below need it. Backspace, Cmd-Z, Cmd-Y, Cmd-A
        // and Cmd-=/- are all bound as actions in the `TextInput` key context,
        // and a matched binding consumes the keystroke before any
        // `on_key_down` listener on the dispatch path runs
        // (`gpui/src/window.rs:5280-5296`), so they never reach here at all.
        // `s`, `c`, `space`, `delete` and `escape` cannot be bound that way:
        // a binding is matched *before* AppKit hands the event to the input
        // context (`gpui_macos/src/window.rs:2217-2250`), so binding a
        // printable key would mean it could never be typed. Hence the gate.
        // An open `KSelect` menu takes its own keys first -- arrows, Home /
        // End, Enter, Escape -- and consuming Escape here is what keeps it from
        // also clearing the timeline selection underneath.
        if self.sidebar.menu.is_some()
            && self.sidebar_menu_key(event.keystroke.key.as_str(), window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.toolbar_menu.is_some()
            && self.toolbar_menu_key(event.keystroke.key.as_str(), window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.text_menu.is_some() && event.keystroke.key.as_str() == "escape" {
            self.text_menu = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.add_track.is_some() && event.keystroke.key.as_str() == "escape" {
            self.add_track = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.clip_speed.is_some() && event.keystroke.key.as_str() == "escape" {
            self.clip_speed = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.transition_popover.is_some() && event.keystroke.key.as_str() == "escape" {
            self.transition_popover = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.sidebar.color_picker.is_some() && event.keystroke.key.as_str() == "escape" {
            self.close_color_picker(cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key.as_str() == "escape"
            && (self.presets_menu.is_some()
                || self.preset_dialog.is_some()
                || self.style_presets.menu_open())
        {
            self.end_look_preview(cx);
            self.presets_menu = None;
            self.preset_dialog = None;
            self.style_presets.close_menu();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // The clips overlays -- the import menu and the record modal
        // (`ClipsSidebar.tsx:764-775`).
        if event.keystroke.key.as_str() == "escape" && self.clips_overlay_escape(cx) {
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key.as_str() == "escape" && self.markers.popover_open() {
            self.marker_escape(window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key.as_str() == "escape" && self.close_timeline_menu(cx) {
            cx.stop_propagation();
            return;
        }
        if ui::text_input_has_focus(window, cx) {
            return;
        }
        if self.marker_key(&event.keystroke, window, cx) {
            cx.stop_propagation();
            window.refresh();
            return;
        }
        if self.timeline_tool_key(&event.keystroke, window, cx) {
            self.range.menu = None;
            cx.stop_propagation();
            window.refresh();
            return;
        }
        let keystroke = &event.keystroke;
        let modifier = keystroke.modifiers.platform || keystroke.modifiers.control;

        if let Some(action) = crate::frame_image::Action::for_keystroke(keystroke) {
            cx.stop_propagation();
            self.run_frame_image_action(action, window, cx);
            return;
        }

        // `if (e.code === "Backspace" || (e.code === "Delete" &&
        // hasNoModifiers))` (`TL/index.tsx:963`) -- note the asymmetry:
        // **Backspace deletes whatever is held**, forward-delete only bare. It
        // is checked before the modifier gates below for that reason.
        if keystroke.key.as_str() == "backspace" {
            cx.stop_propagation();
            self.delete_selection(window, cx);
            return;
        }

        // Undo / redo, registered on `window` by `createStoreHistory`
        // (`ED/context.ts:1931-1948`): `Mod+Z`, `Shift+Mod+Z` and `Mod+Y`.
        if modifier && !keystroke.modifiers.alt {
            match keystroke.key.as_str() {
                "z" => {
                    cx.stop_propagation();
                    if keystroke.modifiers.shift {
                        self.redo(window, cx);
                    } else {
                        self.undo(window, cx);
                    }
                    window.refresh();
                    return;
                }
                "y" => {
                    cx.stop_propagation();
                    self.redo(window, cx);
                    window.refresh();
                    return;
                }
                "d" if !keystroke.modifiers.shift
                    && self
                        .selection
                        .as_ref()
                        .is_some_and(|selection| selection.track == TrackKind::Shape) =>
                {
                    cx.stop_propagation();
                    self.duplicate_shapes(window, cx);
                    window.refresh();
                    return;
                }
                "c" if !keystroke.modifiers.shift
                    && self
                        .selection
                        .as_ref()
                        .is_some_and(|selection| selection.track == TrackKind::Shape) =>
                {
                    cx.stop_propagation();
                    self.copy_shapes();
                    return;
                }
                "v" if !keystroke.modifiers.shift && !self.shape_clipboard.is_empty() => {
                    cx.stop_propagation();
                    self.paste_shapes(window, cx);
                    window.refresh();
                    return;
                }
                // `Cmd/Ctrl+A` expands the selection to the whole track.
                "a" if !keystroke.modifiers.shift => {
                    cx.stop_propagation();
                    self.select_all_on_track(cx);
                    window.refresh();
                    return;
                }
                _ => {}
            }
        }

        if modifier && !keystroke.modifiers.alt {
            // The combo normaliser maps both `=` and `+` onto `=`
            // (`useEditorShortcuts.ts:12-30`); gpui reports the unshifted key,
            // so `shift-=` arrives as `=` too.
            let step = match keystroke.key.as_str() {
                "=" | "+" => Some(1. / 1.1),
                "-" | "_" => Some(1.1),
                _ => None,
            };
            if let Some(step) = step {
                cx.stop_propagation();
                // The origin is `editorState.playbackTime` -- the playhead, not
                // the pointer and not `previewTime` (`Player.tsx:256-271`).
                let origin = self.playhead;
                self.zoom_by(step, origin, cx);
                window.refresh();
            }
            return;
        }
        if let Some(faster) = preview_speed_shortcut(keystroke)
            && !self.has_open_menu()
        {
            cx.stop_propagation();
            self.step_preview_speed(faster, window, cx);
            return;
        }
        if keystroke.modifiers.platform
            || keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.modifiers.shift
        {
            return;
        }
        // The Auto scene picker owns the digits while it is open, which is
        // how a count is chosen without reaching for the pointer.
        if self.camera3d_picker
            && let Ok(count) = keystroke.key.parse::<usize>()
            && (1..=crate::editor_panels::AUTO_CAMERA3D_MAX_SHOTS).contains(&count)
        {
            cx.stop_propagation();
            self.apply_auto_camera3d_scene(count, window, cx);
            window.refresh();
            return;
        }
        match keystroke.key.as_str() {
            "up" | "down" | "home" | "end" => {
                if keystroke.modifiers.function
                    || self.crop.is_some()
                    || self.canvas_selection.is_some()
                    || self.sidebar.menu.is_some()
                    || self.toolbar_menu.is_some()
                    || self.text_menu.is_some()
                    || self.add_track.is_some()
                    || self.clip_speed.is_some()
                    || self.transition_popover.is_some()
                    || self.sidebar.color_picker.is_some()
                    || self.presets_menu.is_some()
                    || self.preset_dialog.is_some()
                    || self.style_presets.menu_open()
                    || self.clips.has_open_menu()
                    || self.audio_picker.is_some()
                    || self.key_prompt.is_some()
                    || self.camera3d_picker
                    || self.frame_controls.is_open()
                {
                    return;
                }
                cx.stop_propagation();
                self.view.preview_time = None;
                self.scene_preview_time = None;
                match keystroke.key.as_str() {
                    "up" | "home" => self.jump_to_start(cx),
                    _ => self.jump_to_end(cx),
                }
            }
            // `e.code === "Backspace" || (e.code === "Delete" &&
            // hasNoModifiers)` (`TL/index.tsx:963`). gpui reports the main
            // delete key as `backspace` and forward-delete as `delete`, which
            // is the same split `e.code` makes.
            "delete" => {
                cx.stop_propagation();
                self.delete_selection(window, cx);
            }
            // `S` toggles the scissors (`Player.tsx:246-254`) and `C` performs
            // the cut (`TL/index.tsx:1007-1013`) -- two different keys, and
            // two different listeners in the source.
            "s" => {
                cx.stop_propagation();
                self.toggle_split_mode(cx);
                window.refresh();
            }
            "c" => {
                cx.stop_propagation();
                self.split_at_playhead(window, cx);
            }
            "escape" => {
                cx.stop_propagation();
                if self.lane_reorder.is_some() {
                    self.cancel_lane_reorder(cx);
                    return;
                }
                if self.minimap_drag.take().is_some() {
                    cx.notify();
                    return;
                }
                if self.audio_picker.is_some() {
                    self.audio_picker = None;
                    cx.notify();
                    return;
                }
                if self.key_prompt.is_some() {
                    self.close_key_prompt(window, cx);
                    return;
                }
                if self.camera3d_picker {
                    self.close_camera3d_picker(cx);
                    return;
                }
                if self.panel_overlay_open
                    && overlay_side_panel(window.viewport_size().width.into())
                {
                    self.panel_overlay_open = false;
                    self.focus_root(window, cx);
                    cx.notify();
                    return;
                }
                if self.marker_escape(window, cx) {
                    window.refresh();
                    return;
                }
                if self.range.mode {
                    self.set_range_mode(false, cx);
                } else if self.split_mode {
                    self.toggle_split_mode(cx);
                } else if !self.range.group.is_empty() {
                    self.set_selection(None, cx);
                    self.note_edit("deselect", None);
                } else if self.timeline_range().is_some() {
                    self.clear_range(window, cx);
                } else if self.selection.is_some() {
                    self.set_selection(None, cx);
                    self.note_edit("deselect", None);
                } else {
                    self.panel_escape(window, cx);
                }
                window.refresh();
            }
            _ => {}
        }
    }

    // -- The timeline transform ----------------------------------------------

    /// `transform.updateZoom(zoom * factor, origin)`.
    fn zoom_by(&mut self, factor: f64, origin: f64, cx: &mut Context<Self>) {
        let total = self.total_duration();
        let zoom = self.view.transform.zoom;
        self.view
            .transform
            .update_zoom(zoom * factor, origin, total);
        self.note_transform("zoom", Some(origin));
        cx.notify();
    }

    fn minimap_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        cx.stop_propagation();
        let (left, width) = timeline::minimap_bounds(f32::from(window.viewport_size().width));
        let total = self.total_duration();
        self.minimap_drag = timeline::MinimapDrag::begin(
            f32::from(event.position.x),
            left,
            width,
            total,
            &mut self.view.transform,
        );
        if self.minimap_drag.is_some() {
            tracing::debug!(
                kind = ?self.minimap_drag.map(|drag| drag.kind),
                position = ?event.position,
                "timeline minimap drag started"
            );
            self.view.preview_time = None;
            cx.notify();
        }
    }

    /// One line per transform change. The zoom anchor and the pan clamp are
    /// only checkable end to end if the numbers come out of the running app,
    /// so they do -- at `info`, because the frame pump's own logging is at
    /// `debug` and would drown it.
    fn note_transform(&self, reason: &'static str, origin: Option<f64>) {
        tracing::info!(
            reason,
            zoom = format!("{:.4}", self.view.transform.zoom),
            position = format!("{:.4}", self.view.transform.position),
            origin = origin.map(|origin| format!("{origin:.4}")),
            "timeline transform"
        );
    }

    fn wheel_pans_time(&self, event: &gpui::ScrollWheelEvent, window: &Window) -> bool {
        let pixels = event.delta.pixel_delta(window.line_height());
        let (x, y) = (f32::from(pixels.x).abs(), f32::from(pixels.y).abs());
        x > y * 0.5
            || event.modifiers.shift
            || (mouse_wheel_lines(&event.delta)
                && f32::from(self.timeline_scroll.max_offset().y) <= 0.)
    }

    /// The wheel (`TL/index.tsx:1189-1207`), rAF-coalescing aside.
    ///
    /// gpui's scroll delta is the amount the *content* moves, which is the
    /// opposite sign to the DOM's `deltaX`/`deltaY` (`div.rs:3123-3124` adds it
    /// straight onto a scroll offset that is negative when scrolled down), so
    /// it is negated back into the source's convention before any of the
    /// source's arithmetic touches it.
    fn timeline_wheel(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pixels = event.delta.pixel_delta(window.line_height());
        let delta_x = -f32::from(pixels.x) as f64;
        let delta_y = -f32::from(pixels.y) as f64;
        let total = self.total_duration();

        let horizontal = self.wheel_pans_time(event, window);
        if event.modifiers.control || horizontal {
            let offset = self.timeline_scroll.offset();
            let editor = cx.entity().downgrade();
            cx.defer(move |cx| {
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, _| {
                        this.timeline_scroll.set_offset(offset);
                    });
                }
            });
        }

        if event.modifiers.control {
            let origin = self.view.preview_time.unwrap_or(self.playhead);
            let delta = timeline::wheel_zoom_delta(delta_y, self.view.transform.zoom);
            let zoom = self.view.transform.zoom;
            self.view.transform.update_zoom(zoom + delta, origin, total);
        } else if horizontal {
            let delta = if delta_x.abs() > 0.5 {
                delta_x
            } else {
                delta_y
            };
            let viewport_width: f32 = window.viewport_size().width.into();
            let content_width = timeline::content_width(viewport_width);
            // A mouse notch is one to three lines of about 26 px, which crawls
            // across a wide timeline, so each line steps a share of the view.
            let delta = if mouse_wheel_lines(&event.delta) {
                let line = f64::from(f32::from(window.line_height())).max(1.);
                delta / line * (f64::from(content_width) / 25.).max(line)
            } else {
                delta
            };
            let secs_per_pixel = self.view.transform.secs_per_pixel(content_width);
            let position = self.view.transform.position + secs_per_pixel * delta;
            self.view.transform.set_position(position, total);
        } else {
            return;
        }
        self.note_transform("wheel", None);
        cx.notify();
    }

    /// Pinch-to-zoom. In the webview a trackpad pinch arrives as `ctrl+wheel`
    /// and goes down the `e.ctrlKey` branch above; gpui delivers a native
    /// [`gpui::PinchEvent`] instead, so this is the one place the transcription
    /// cannot be literal. The mapping is Chromium's own synthesis --
    /// `deltaY = -delta * 100` -- fed into the same
    /// `deltaY * sqrt(zoom) / 30`, so the feel and the anchor match.
    fn timeline_pinch(
        &mut self,
        event: &gpui::PinchEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let total = self.total_duration();
        let origin = self.view.preview_time.unwrap_or(self.playhead);
        let delta_y = -(event.delta as f64) * 100.;
        let delta = timeline::wheel_zoom_delta(delta_y, self.view.transform.zoom);
        let zoom = self.view.transform.zoom;
        self.view.transform.update_zoom(zoom + delta, origin, total);
        self.note_transform("pinch", Some(origin));
        cx.notify();
    }

    pub(crate) fn invalidate_playback_chrome(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_playhead_layer(cx);
        self.invalidate_transport_clock(cx);
        // While playing, nothing else the parent renders reads the playhead:
        // the canvas overlay is hidden (`canvas_overlay_visible`) and the
        // scene-mode pane gates on it too. Notifying the parent here would
        // rebuild every cached section -- header, toolbar, sidebar included --
        // at the 60Hz playhead rate, which is the same class of rebuild that
        // measured 40ms/frame on the text-panel sidebar. A paused playhead
        // change keeps the full invalidation: the overlay's element boxes
        // appear and disappear as the playhead crosses segments. Pointer hover
        // goes through `invalidate_hover_chrome` instead, and an arriving
        // paused frame whose layout changed still notifies the whole editor.
        if !self.playing {
            cx.notify();
        }
    }

    fn emit_preview_frame(&self) {
        let Some(instance) = &self.instance else {
            return;
        };
        if self.playing {
            return;
        }
        let time = self.view.preview_time.unwrap_or(self.playhead).max(0.0);
        request_frame(
            instance,
            (time * EDITOR_PREVIEW_FPS as f64).floor() as u32,
            self.preview_resolution(),
        );
    }

    /// Redraw the paused frame once at the canvas's device-pixel size.
    ///
    /// Playback and paused interactions keep rendering at the saved preview
    /// quality, so their cost does not change. Half and Full frames are
    /// smaller than a large Retina canvas and get magnified, so once the
    /// preview has been still for `delay` (a pause, the end of a scrub or an
    /// edit, a resize) the same frame is rendered again at the canvas size.
    /// Quarter is an explicit choice for speed and is drawn as chosen.
    pub(crate) fn schedule_sharp_preview(
        &mut self,
        delay: Duration,
        cx: &mut Context<Self>,
    ) -> SharpPreview {
        self.sharp_preview = None;
        if self.playing {
            return SharpPreview::Playing;
        }
        if self.preview_quality == crate::store::EditorPreviewQuality::Quarter {
            return SharpPreview::ChosenQuality;
        }
        if self.preparing_presentation.is_some()
            || self.ordinary_handoff_frame.is_some()
            || self.preparing_transport_active()
        {
            return SharpPreview::Handoff;
        }
        let Some(instance) = self.instance.clone() else {
            return SharpPreview::NoEngine;
        };
        let Some(canvas) = self.preview_canvas_px.get() else {
            return SharpPreview::NoCanvas;
        };
        if !sharp_preview_needed(canvas, self.preview.read(cx).frame_size) {
            return SharpPreview::AlreadySharp;
        }
        // A newer paused request means the preview is moving again; its frame
        // schedules its own redraw when it lands.
        let requests = instance.preview_tx.subscribe();
        self.sharp_preview = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let engine = instance.playback_watch();
            let mut waited = Duration::ZERO;
            while *engine.borrow() {
                if waited >= SHARP_PREVIEW_ENGINE_WAIT {
                    return;
                }
                cx.background_executor()
                    .timer(SHARP_PREVIEW_ENGINE_POLL)
                    .await;
                waited += SHARP_PREVIEW_ENGINE_POLL;
            }
            if requests.has_changed().unwrap_or(true) {
                return;
            }
            let _ = this.update(cx, |view, cx| {
                if view.playing || !view.is_instance(&instance) {
                    return;
                }
                let Some(canvas) = view.preview_canvas_px.get() else {
                    return;
                };
                // The frame on screen, not one rebuilt from the playhead: a
                // stale hover time or a seconds round trip would redraw a
                // different moment.
                let frame = view.preview.read(cx).frame_number;
                // A paused request sent before this was scheduled but not yet
                // answered: redrawing the old frame would replace it.
                let requested_since_pause = view
                    .paused_requests
                    .as_ref()
                    .is_none_or(|requests| requests.has_changed().unwrap_or(true));
                let duration = instance
                    .project_config
                    .1
                    .borrow()
                    .timeline
                    .as_ref()
                    .map_or(0.0, |timeline| timeline.duration());
                let pending = instance
                    .preview_tx
                    .borrow()
                    .is_some_and(|(requested, _, _)| {
                        last_preview_frame(duration).map_or(requested, |last| requested.min(last))
                            != frame
                    });
                if requested_since_pause && pending {
                    return;
                }
                instance.preview_tx.send_modify(|value| {
                    *value = Some((frame, EDITOR_PREVIEW_FPS, XY::new(canvas[0], canvas[1])))
                });
            });
        }));
        SharpPreview::Scheduled
    }

    /// A handoff from the preparing preview finished. While it was running the
    /// guards above turned every redraw away, including the one the handoff's
    /// own frame asked for, so a paused editor asks again here.
    fn paused_handoff_done(&mut self, cx: &mut Context<Self>) -> Option<SharpPreview> {
        (!self.playing).then(|| self.schedule_sharp_preview(Duration::ZERO, cx))
    }

    fn finish_ordinary_handoff(
        &mut self,
        target: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SharpPreview> {
        if self.ordinary_handoff_frame != Some(target) {
            return None;
        }
        self.ordinary_handoff_frame = None;
        let resume = self
            .preparing_presentation
            .take()
            .is_some_and(|presentation| presentation.playback.playing);
        self.preparing_seed = None;
        if resume {
            self.start_playback(self.playhead, cx);
        }
        let sharp = self.paused_handoff_done(cx);
        cx.notify();
        window.refresh();
        sharp
    }

    pub(crate) fn preview_frames_presented(&self) -> Option<u64> {
        self.stats
            .as_ref()
            .map(|stats| stats.presented.load(Ordering::Relaxed))
    }

    /// `onMouseMove` on the timeline container (`TL/index.tsx:1170-1188`):
    /// while paused, the pointer's time becomes `previewTime`; outside the
    /// content column, and at all times while playing, it is cleared.
    pub(crate) fn timeline_hover(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        // `if (editorState.playing) return;` -- the handler bails *before* it
        // writes, so a preview time set while paused survives a play rather
        // than being cleared. The ghost is hidden by the render's own
        // `!editorState.playing` gate instead (`TL/index.tsx:1246-1253`).
        if self.playing || self.drag.is_some() || self.minimap_drag.is_some() {
            return;
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let next = timeline::preview_time_from_x(x, viewport_width, self.view.transform);
        if next != self.view.preview_time {
            self.view.preview_time = next;
            self.emit_preview_frame();
            self.invalidate_playhead_chrome(cx);
        }
    }

    fn timeline_hover_leave(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.playing || self.view.preview_time.is_none() {
            return;
        }
        self.view.preview_time = None;
        self.emit_preview_frame();
        self.invalidate_playhead_chrome(cx);
    }

    /// Pointer-hover state that only the timeline, the transport and the
    /// canvas overlay read. Notifying `self` would rebuild the header, toolbar
    /// and sidebar on every pointer move, because each section observes the
    /// editor. Notifying a child view marks its ancestors dirty instead, so
    /// this window and its canvas overlay still re-render while the untouched
    /// sections are reused from their cache.
    fn invalidate_hover_chrome(&mut self, cx: &mut Context<Self>) {
        self.timeline_view.update(cx, |_, cx| cx.notify());
        self.invalidate_playhead_chrome(cx);
    }

    /// The playhead and the hover ghost line, which the timeline overlay draws.
    /// A create ghost that follows the pointer inside a row is caught by
    /// [`timeline_rows_key`].
    fn invalidate_playhead_chrome(&mut self, cx: &mut Context<Self>) {
        self.invalidate_playhead_layer(cx);
        self.invalidate_transport_clock(cx);
    }

    fn transport_clock(&self) -> TransportClock {
        transport_clock(self.view, self.playhead, !self.playing || self.is_at_end())
    }

    /// Redraws the transport bar only when the clock, the play button or the
    /// zoom slider it draws would change.
    fn invalidate_transport_clock(&mut self, cx: &mut Context<Self>) {
        if self.transport_drawn.get() != Some(self.transport_clock()) {
            self.transport_controls.update(cx, |_, cx| cx.notify());
        }
    }

    /// The timeline layer that draws the playhead: the overlay, or the rows
    /// while [`Self::timeline_merged`].
    fn invalidate_playhead_layer(&mut self, cx: &mut Context<Self>) {
        let layer = if self.timeline_merged(cx) {
            &self.timeline_view
        } else {
            &self.timeline_overlay_view
        };
        layer.update(cx, |_, cx| cx.notify());
    }

    /// State only the sidebar draws, such as a caption model download's
    /// progress. Same idea as [`Self::invalidate_hover_chrome`]: the header,
    /// toolbar, transport and timeline stay cached.
    pub(crate) fn invalidate_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_view.update(cx, |_, cx| cx.notify());
    }

    pub(crate) fn invalidate_transcript(&mut self, cx: &mut Context<Self>) {
        self.transcript_view.update(cx, |_, cx| cx.notify());
    }

    /// The lane under the pointer, which only the timeline draws from: its
    /// row tint and the create ghosts.
    fn set_hovered_track(
        &mut self,
        track: Option<TrackKind>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view.hovered_track != track {
            self.view.hovered_track = track;
            if track != Some(TrackKind::Scene) {
                self.scene_preview_time = None;
            }
            self.invalidate_hover_chrome(cx);
        }
    }

    // -- Timeline seeking ----------------------------------------------------

    fn time_at(&self, x: f32, viewport_width: f32) -> f64 {
        timeline::time_from_x(
            x,
            viewport_width,
            self.view.transform,
            self.total_duration(),
        )
    }

    pub(crate) fn timeline_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        ruler: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || self.transport.is_none() {
            return;
        }
        self.focus_root(window, cx);
        if self.markers.mode {
            self.place_marker_at_x(f32::from(event.position.x), window, cx);
            return;
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let time = self.time_at(f32::from(event.position.x), viewport_width);
        self.range.menu = None;
        if ruler {
            self.range.pending_add = None;
        }
        if ruler && (event.modifiers.platform || event.modifiers.control) {
            self.begin_range_drag(time, None, cx);
            self.invalidate_playhead_layer(cx);
        } else if ruler {
            // `applyScrub()` runs immediately on mousedown.
            self.scrub = Some(Scrub::Ruler);
            self.seek_to_time(time, cx);
        } else {
            self.scrub = Some(Scrub::Press {
                time,
                x: f32::from(event.position.x),
                y: f32::from(event.position.y),
            });
        }
        cx.notify();
    }

    pub(crate) fn timeline_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The source clamps the pointer to the content edges while scrubbing
        // (`beginRulerScrub`'s `contentEdges`), so a drag past either end
        // parks the playhead there instead of doing nothing.
        let viewport_width: f32 = window.viewport_size().width.into();
        let left = timeline::content_left();
        let right = left + timeline::content_width(viewport_width);
        let x = f32::from(event.position.x).clamp(left, right);
        match self.scrub {
            Some(Scrub::Ruler) => {}
            // An empty zoom or 3D lane arms a create drag from this same
            // press, which owns it; only a press with no drag is a marquee.
            Some(Scrub::Press {
                time,
                x: press_x,
                y: press_y,
            }) if self.drag.is_none()
                && (f32::from(event.position.x) - press_x)
                    .abs()
                    .max((f32::from(event.position.y) - press_y).abs())
                    >= timeline_tools::RANGE_DRAG_PX =>
            {
                self.begin_range_drag(time, Some(press_y), cx);
                let current = self.time_at(x, viewport_width);
                self.update_range_drag(
                    (time, Some(press_y)),
                    (current, f32::from(event.position.y)),
                    window,
                    cx,
                );
                return;
            }
            Some(Scrub::Range { anchor, anchor_y }) => {
                let current = self.time_at(x, viewport_width);
                self.update_range_drag(
                    (anchor, anchor_y),
                    (current, f32::from(event.position.y)),
                    window,
                    cx,
                );
                return;
            }
            _ => return,
        }
        let time = self.time_at(x, viewport_width);
        // No throttle: `preview_tx` is a `watch`, so a push that a newer one
        // supersedes is simply overwritten, and the preview renderer cancels
        // in-flight work when it sees a newer instruction
        // (`editor_instance.rs:563-575`).
        self.scrub_to_time(time, cx);
    }

    /// The **timeline's own** mouseup, the one the source registers on
    /// `e.currentTarget` (`TL/index.tsx:1157-1162`): a press that is released
    /// over the timeline seeks to where it landed.
    fn timeline_mouse_up(&mut self, cx: &mut Context<Self>) {
        if matches!(self.scrub, Some(Scrub::Range { .. })) {
            self.scrub = None;
            self.finish_range_drag(cx);
            return;
        }
        if let Some(Scrub::Press { time, .. }) = self.scrub.take() {
            self.clear_marker_selection();
            if self.range.mark_in.is_some() || self.range.mark_out.is_some() {
                self.range.mark_in = None;
                self.range.mark_out = None;
                self.invalidate_playhead_layer(cx);
            }
            self.seek_to_time(time, cx);
            // The other half of that listener: a press on bare timeline also
            // clears the selection (`TL/index.tsx:1157-1163`). It is gated on
            // the zoom drag state being idle there, which it always is by the
            // time this runs -- a press *on* a segment stops propagating and
            // never arms this.
            let had = self.selection.is_some();
            self.set_selection(None, cx);
            if had {
                self.note_edit("deselect", None);
            }
        }
        cx.notify();
    }

    /// The **window's** mouseup, which the source uses only to dispose the
    /// press listener (`createEventListener(window, "mouseup", () =>
    /// dispose())`) and to end a ruler scrub. It runs after the timeline's own
    /// handler -- gpui bubbles child to parent -- so a press released *outside*
    /// the timeline is dropped rather than seeking.
    pub(crate) fn window_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.range.pending_add = None;
        match self.scrub.take() {
            Some(Scrub::Range { .. }) => self.finish_range_drag(cx),
            Some(_) => cx.notify(),
            None => {}
        }
    }

    // -- Editing: the pointer ------------------------------------------------

    /// `secsPerPixel()` (`TL/context.ts:91-92`), over the clip track's own box.
    pub(crate) fn secs_per_pixel(&self, viewport_width: f32) -> f64 {
        self.view
            .transform
            .secs_per_pixel(timeline::content_width(viewport_width))
    }

    /// Which pose dot the press landed on, if any. The dots are drawn inside
    /// the box, so this is asked only after the handles have had their say.
    fn camera3d_pose_dot_at(&self, index: usize, x: f64, secs_per_pixel: f64) -> Option<bool> {
        let segment = self.timeline.segments(TrackKind::ThreeD).get(index)?;
        let left = (segment.start - self.view.transform.position) / secs_per_pixel;
        let right = (segment.end - self.view.transform.position) / secs_per_pixel;
        let inset = f64::from(timeline::CAMERA3D_POSE_DOT_INSET);
        let size = f64::from(timeline::CAMERA3D_POSE_DOT);
        if right - left < inset * 2. + size * 2. + 6. {
            return None;
        }
        if (left + inset..=left + inset + size).contains(&x) {
            return Some(false);
        }
        (right - inset - size..=right - inset)
            .contains(&x)
            .then_some(true)
    }

    /// A window x as pixels into the track content column, the space every
    /// segment box is laid out in.
    fn content_x(&self, window_x: f32) -> f64 {
        (window_x - timeline::content_left()) as f64
    }

    /// `useSetPreviewTime` (`TL/Track.tsx:260-266`): every trim writes the edge
    /// it is moving into `previewTime`, so the transport clock reads out the
    /// value being dragged.
    fn set_preview_time(&mut self, time: f64) {
        self.view.preview_time = Some(time.clamp(0.0, self.total_duration()));
        self.emit_preview_frame();
    }

    /// `setEditorState("timeline", "selection", ...)`.
    pub(crate) fn set_selection(&mut self, selection: Option<Selection>, cx: &mut Context<Self>) {
        if !self.range.group.is_empty() {
            self.range.group.clear();
            self.timeline_view.update(cx, |_, cx| cx.notify());
        }
        self.follow_selection_to_style(selection.as_ref(), cx);
        if self.selection != selection {
            self.text_menu = None;
            self.style_presets.close_menu();
            self.dismiss_frame_controls(cx);
            self.end_field_edit(cx);
            self.close_color_picker(cx);
            self.sidebar.menu = None;
            dismiss_indexed_sidebar_menu(&mut self.sidebar.menu);
            self.sidebar.style_target = None;
            self.sidebar.scroll.set_offset(gpui::point(px(0.), px(0.)));
            self.follow_camera3d_look(selection.as_ref());
            self.canvas_selection = selection.as_ref().and_then(|selection| {
                if selection.indices.len() != 1 {
                    return None;
                }
                let index = selection.indices[0];
                match selection.track {
                    TrackKind::Image => Some(crate::editor_canvas::CanvasSelection::Image(index)),
                    TrackKind::Text => Some(crate::editor_canvas::CanvasSelection::Text(index)),
                    TrackKind::Mask => Some(crate::editor_canvas::CanvasSelection::Mask(index)),
                    TrackKind::Shape => Some(crate::editor_canvas::CanvasSelection::Shape(index)),
                    _ => None,
                }
            });
            if selection.is_some() {
                self.clear_marker_selection();
                self.key_prompt = None;
                if self.audio_import_pending != Some(self.audio_picker_generation) {
                    self.audio_picker = None;
                    self.audio_picker_request = None;
                }
            }
            self.selection = selection;
            self.refresh_image_asset_status();
            cx.notify();
        }
    }

    /// A 3D shot arriving in the selection brings its own half of the Look
    /// grid with it, so the ring on the look it is sitting on is visible
    /// without hunting for the tab it lives under.
    ///
    /// Only on the way in, and only when the shot itself changed: an edit that
    /// stops a shot matching must not pull the grid out from under the pointer
    /// mid-drag, and a shot that matches nothing keeps whichever half the user
    /// was last looking at.
    fn follow_camera3d_look(&mut self, selection: Option<&Selection>) {
        let Some(next) =
            selection.filter(|next| next.track == TrackKind::ThreeD && next.indices.len() == 1)
        else {
            return;
        };
        let same_shot = self.selection.as_ref().is_some_and(|current| {
            current.track == TrackKind::ThreeD && current.indices == next.indices
        });
        if same_shot {
            return;
        }
        if let Some(look) = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.camera3d_segments.get(next.indices[0]))
            .and_then(crate::editor_panels::match_camera3d_look)
        {
            self.sidebar.camera3d_angles = look.kind == crate::editor_panels::LookKind::Angle;
        }
    }

    fn select_lane_header(&mut self, kind: TrackKind, lane: u32, cx: &mut Context<Self>) {
        let time = self.preview_or_playhead();
        let segments = self.timeline.segments(kind);
        let mut active = segments.iter().enumerate().filter(|(_, segment)| {
            segment.lane == lane && time >= segment.start && time < segment.end
        });
        let active_index = if kind == TrackKind::Clip {
            active.next_back()
        } else {
            active.next()
        }
        .map(|(index, _)| index);
        let index = active_index.or_else(|| {
            segments
                .iter()
                .enumerate()
                .find(|(_, segment)| segment.lane == lane)
                .map(|(index, _)| index)
        });
        let seek_time = active_index
            .is_none()
            .then(|| index.and_then(|index| segments.get(index).map(|segment| segment.start)))
            .flatten();
        self.set_selection(index.map(|index| Selection::single(kind, index)), cx);
        if let Some(time) = seek_time {
            self.seek_to_time(time, cx);
        }
    }

    /// A press on a track row. Whatever it lands on decides everything:
    /// a handle trims, a body moves (or splits, in split mode), and bare track
    /// falls through to the timeline container's own press-to-seek -- except on
    /// the zoom track, which creates a segment there.
    pub(crate) fn track_mouse_down(
        &mut self,
        kind: TrackKind,
        lane: u32,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || self.transport.is_none() {
            return;
        }
        self.focus_root(window, cx);
        if self.range.mode {
            return;
        }
        if self.markers.mode {
            cx.stop_propagation();
            self.place_marker_at_x(f32::from(event.position.x), window, cx);
            return;
        }
        if self.clip_anim.is_some() {
            self.clip_anim = None;
            self.clip_anim_generation += 1;
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let x = self.content_x(f32::from(event.position.x));
        let position = self.view.transform.position;
        let total = if kind.can_extend_timeline() {
            f64::INFINITY
        } else {
            self.total_duration()
        };
        let hit = edits::hit_test(
            &timeline::drawn_segments(kind, self.timeline.segments(kind), secs_per_pixel),
            lane,
            x,
            position,
            secs_per_pixel,
        );
        let press_time = timeline::time_from_x(
            f32::from(event.position.x),
            viewport_width,
            self.view.transform,
            total,
        );
        // The whole geometry of the press, so a scripted click's predicted
        // seconds can be checked against what the app actually resolved.
        tracing::debug!(
            track = ?kind,
            lane,
            hit = ?hit,
            x = format!("{x:.2}"),
            secs_per_pixel = format!("{secs_per_pixel:.6}"),
            press_time = format!("{press_time:.4}"),
            split = self.split_mode,
            shift = event.modifiers.shift,
            platform = event.modifiers.platform,
            control = event.modifiers.control,
            alt = event.modifiers.alt,
            selection = ?self.selection,
            "timeline press"
        );

        // The selected 3D shot's pose dots: a press on one picks that pose
        // instead of starting a move. Only inside the body, so the resize
        // handles keep the outer pixels.
        if kind == TrackKind::ThreeD
            && let edits::Hit::Body { index } = hit
            && self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.contains(TrackKind::ThreeD, index))
            && let Some(end) = self.camera3d_pose_dot_at(index, x, secs_per_pixel)
        {
            cx.stop_propagation();
            self.select_camera3d_pose_from_timeline(index, end, cx);
            return;
        }

        let index = match hit {
            Hit::Empty => {
                if matches!(kind, TrackKind::Zoom | TrackKind::ThreeD) {
                    self.begin_gap_create(
                        kind,
                        secs_per_pixel,
                        f32::from(event.position.x),
                        viewport_width,
                        window,
                        cx,
                    );
                } else if matches!(
                    kind,
                    TrackKind::Image
                        | TrackKind::Style
                        | TrackKind::Audio
                        | TrackKind::Caption
                        | TrackKind::Keyboard
                        | TrackKind::Text
                        | TrackKind::Shape
                        | TrackKind::Mask
                        | TrackKind::Scene
                ) {
                    // Adding waits for the release, so a drag from empty lane
                    // space can become a marquee instead.
                    let time = if kind == TrackKind::Scene {
                        let Some(time) = timeline::preview_time_from_x(
                            f32::from(event.position.x),
                            viewport_width,
                            self.view.transform,
                        ) else {
                            cx.stop_propagation();
                            return;
                        };
                        time
                    } else {
                        press_time
                    };
                    self.range.pending_add = Some(timeline_tools::PendingAdd {
                        kind,
                        lane,
                        time,
                        secs_per_pixel,
                    });
                }
                return;
            }
            Hit::Body { index } | Hit::Handle { index, .. } => index,
        };

        // Everything below is inside a segment, and the source stops the press
        // there (`e.stopPropagation()` at the top of every `SegmentRoot`'s
        // `onMouseDown`, and inside `createMouseDownDrag`).
        cx.stop_propagation();

        if self.split_mode {
            self.split_at_pointer(
                kind,
                index,
                x,
                secs_per_pixel,
                event.modifiers.alt,
                window,
                cx,
            );
            return;
        }

        if event.click_count == 2
            && self.double_click_segment(
                kind,
                lane,
                hit,
                position + x * secs_per_pixel,
                secs_per_pixel,
                window,
                cx,
            )
        {
            return;
        }

        let modifiers = (
            event.modifiers.shift,
            event.modifiers.platform || event.modifiers.control,
        );
        let segments = self.timeline.segments(kind);
        if index >= segments.len() {
            return;
        }
        let (start, end) = (segments[index].start, segments[index].end);
        // A key press's end handle sits where its drawn end is, so the trim
        // starts there.
        let drawn_end = if kind == TrackKind::Keyboard {
            timeline::keyboard_visible_ends(segments, secs_per_pixel)[index].unwrap_or(end)
        } else {
            end
        };

        // The clip's own recording-domain edges, which its handles move.
        let source_edges = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.segments.get(index))
            .map(|segment| (segment.start, segment.end));

        let audio_segment = if kind == TrackKind::Audio {
            self.project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.audio_segments.get(index))
        } else {
            None
        };
        let kind_of_drag = match (kind, hit) {
            // The clip's handles: recording-domain, no promotion threshold, no
            // selection on release.
            (TrackKind::Clip, Hit::Handle { start: true, .. }) => {
                source_edges.map(|(start, _)| DragKind::ClipTrimStart { start })
            }
            (TrackKind::Clip, Hit::Handle { start: false, .. }) => {
                source_edges.map(|(_, end)| DragKind::ClipTrimEnd { end })
            }
            (TrackKind::Clip, Hit::Body { .. }) => None,
            (_, Hit::Handle { start: true, .. }) => {
                let min = edits::min_segment_duration(kind, secs_per_pixel);
                let bounds = edits::trim_start_bounds(segments, lane, index, min, total);
                Some(DragKind::TrimStart {
                    start,
                    bounds: audio_segment.map_or(bounds, |segment| {
                        edits::audio_trim_start_bounds(segment, bounds)
                    }),
                })
            }
            (_, Hit::Handle { start: false, .. }) => {
                let min = edits::min_segment_duration(kind, secs_per_pixel);
                let bounds = edits::trim_end_bounds(segments, lane, index, min, total);
                Some(DragKind::TrimEnd {
                    end: drawn_end,
                    bounds: audio_segment.map_or(bounds, |segment| {
                        edits::audio_trim_end_bounds(segment, bounds)
                    }),
                })
            }
            (_, Hit::Body { .. }) => Some(DragKind::Move {
                start,
                end,
                bounds: edits::move_bounds(segments, lane, index, total),
            }),
            (_, Hit::Empty) => None,
        };

        // A caption tied to its clip stays on that clip's piece: its handles
        // and body stop at the piece's edges.
        let kind_of_drag = match kind {
            TrackKind::Caption => kind_of_drag.map(|drag| {
                crate::transcription::tied_caption_window(
                    &self.project,
                    index,
                    &self.clip_display_durations,
                )
                .map_or(drag, |window| keep_drag_in_window(drag, window))
            }),
            _ => kind_of_drag,
        };
        let clip_handle = matches!(
            kind_of_drag,
            Some(DragKind::ClipTrimStart { .. } | DragKind::ClipTrimEnd { .. })
        );
        let Some(drag_kind) = kind_of_drag else {
            self.commit_clip_rename(window, cx);
            self.press_clip_body(
                index,
                f32::from(event.position.x),
                modifiers,
                press_time,
                cx,
            );
            return;
        };

        // `projectHistory.pause()` for the whole drag: sixty intermediate
        // states become one undo entry.
        self.history.pause();
        self.arm_drag_snap(kind, Some(index));
        tracing::debug!(track = ?kind, lane, index, kind = ?drag_kind, "timeline drag armed");
        self.drag = Some(Drag {
            track: kind,
            index,
            kind: drag_kind,
            down_x: f32::from(event.position.x),
            // The clip's handles measure from the press; every other drag
            // measures from wherever the 2px promotion happened.
            origin_x: clip_handle.then_some(f32::from(event.position.x)),
            moved: false,
            threshold: if clip_handle { 0. } else { 2. },
            selects_on_click: !clip_handle,
            shift: modifiers.0,
            multi: modifiers.1,
            press_time,
            paused: true,
        });
        cx.notify();
    }

    fn lane_reorderable(kind: TrackKind) -> bool {
        matches!(
            kind,
            TrackKind::Style
                | TrackKind::Image
                | TrackKind::Text
                | TrackKind::Shape
                | TrackKind::Mask
                | TrackKind::Audio
        )
    }

    fn lane_reorder_rows(&self, source: TrackRow) -> Vec<TrackRow> {
        let overlay = source.kind.overlay_track(source.lane).is_some();
        self.timeline
            .rows
            .iter()
            .copied()
            .filter(|row| {
                if overlay {
                    row.kind.overlay_track(row.lane).is_some()
                } else {
                    row.kind == source.kind
                }
            })
            .collect()
    }

    fn can_reorder_lane(&self, source: TrackRow) -> bool {
        Self::lane_reorderable(source.kind) && self.lane_reorder_rows(source).len() > 1
    }

    fn lane_reorder_target_index(&self, source: TrackRow, pointer_y: f32) -> usize {
        let rows = self.lane_reorder_rows(source);
        if rows.is_empty() {
            return 0;
        }
        let bounds = self.timeline_scroll.bounds();
        let content_y =
            pointer_y - f32::from(bounds.origin.y) - f32::from(self.timeline_scroll.offset().y);
        let stride = self.timeline.track_height() + TRACK_ROW_GAP;
        let remaining = self
            .timeline
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| **row != source && rows.contains(row))
            .collect::<Vec<_>>();
        remaining
            .iter()
            .position(|(index, _)| {
                content_y < *index as f32 * stride + self.timeline.track_height() / 2.
            })
            .unwrap_or(remaining.len())
    }

    fn lane_reorder_position_valid(&self, source: TrackRow, x: f32, y: f32) -> bool {
        let bounds = self.timeline_scroll.bounds();
        if !(x >= f32::from(bounds.left())
            && x <= f32::from(bounds.right())
            && y >= f32::from(bounds.top())
            && y <= f32::from(bounds.bottom()))
        {
            return false;
        }
        let content_y = y - f32::from(bounds.top()) - f32::from(self.timeline_scroll.offset().y);
        let stride = self.timeline.track_height() + TRACK_ROW_GAP;
        let row_index = (content_y / stride).floor().max(0.) as usize;
        if content_y - row_index as f32 * stride >= self.timeline.track_height() {
            return true;
        }
        let Some(row) = self.timeline.rows.get(row_index) else {
            return true;
        };
        if source.kind.overlay_track(source.lane).is_some() {
            row.kind.overlay_track(row.lane).is_some()
        } else {
            row.kind == source.kind
        }
    }

    fn begin_lane_reorder(
        &mut self,
        source: TrackRow,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_reorder_lane(source) || self.lane_reorder.is_some() {
            return;
        }
        self.focus_root(window, cx);
        let target_index = self
            .lane_reorder_rows(source)
            .iter()
            .position(|row| *row == source)
            .unwrap_or(0);
        self.lane_reorder = Some(LaneReorder {
            source,
            target_index,
            down_x: f32::from(position.x),
            down_y: f32::from(position.y),
            pointer_x: f32::from(position.x),
            pointer_y: f32::from(position.y),
            dragging: false,
            paused: false,
            autoscroll_pending: false,
        });
        cx.notify();
    }

    fn update_lane_reorder(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.lane_reorder else {
            return;
        };
        let x = f32::from(position.x);
        let y = f32::from(position.y);
        let promote = !current.dragging
            && ((x - current.down_x).abs() >= 4. || (y - current.down_y).abs() >= 4.);
        if !current.dragging && !promote {
            return;
        }
        let valid_target = self.lane_reorder_position_valid(current.source, x, y);
        let target_index = valid_target
            .then(|| self.lane_reorder_target_index(current.source, y))
            .unwrap_or(current.target_index);
        if promote {
            self.history.pause();
        }
        if let Some(reorder) = self.lane_reorder.as_mut() {
            reorder.target_index = target_index;
            reorder.pointer_x = x;
            reorder.pointer_y = y;
            reorder.dragging = true;
            reorder.paused = true;
        }
        self.schedule_lane_reorder_autoscroll(window, cx);
        cx.notify();
    }

    fn lane_reorder_autoscroll_delta(&self) -> f32 {
        let Some(reorder) = self.lane_reorder.filter(|reorder| reorder.dragging) else {
            return 0.;
        };
        if !self.lane_reorder_position_valid(reorder.source, reorder.pointer_x, reorder.pointer_y) {
            return 0.;
        }
        let bounds = self.timeline_scroll.bounds();
        let top = f32::from(bounds.top());
        let bottom = f32::from(bounds.bottom());
        let edge = 32.;
        if reorder.pointer_y < top + edge {
            let strength = ((top + edge - reorder.pointer_y) / edge).clamp(0., 1.);
            14. * strength * strength
        } else if reorder.pointer_y > bottom - edge {
            let strength = ((reorder.pointer_y - (bottom - edge)) / edge).clamp(0., 1.);
            -14. * strength * strength
        } else {
            0.
        }
    }

    fn schedule_lane_reorder_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lane_reorder_autoscroll_delta() == 0.
            || self
                .lane_reorder
                .is_none_or(|reorder| reorder.autoscroll_pending)
        {
            return;
        }
        if let Some(reorder) = self.lane_reorder.as_mut() {
            reorder.autoscroll_pending = true;
        }
        cx.on_next_frame(window, |this, window, cx| {
            this.lane_reorder_autoscroll_frame(window, cx);
        });
    }

    fn lane_reorder_autoscroll_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reorder) = self.lane_reorder.as_mut() else {
            return;
        };
        reorder.autoscroll_pending = false;
        let delta = self.lane_reorder_autoscroll_delta();
        if delta == 0. {
            return;
        }
        let offset = self.timeline_scroll.offset();
        let current_y = f32::from(offset.y);
        let max_y = f32::from(self.timeline_scroll.max_offset().y).max(0.);
        let next_y = (current_y + delta).clamp(-max_y, 0.);
        if next_y == current_y {
            return;
        }
        self.timeline_scroll.set_offset(point(offset.x, px(next_y)));
        let Some(reorder) = self.lane_reorder else {
            return;
        };
        let target_index = self.lane_reorder_target_index(reorder.source, reorder.pointer_y);
        if let Some(reorder) = self.lane_reorder.as_mut() {
            reorder.target_index = target_index;
        }
        cx.notify();
        window.refresh();
        self.schedule_lane_reorder_autoscroll(window, cx);
    }

    fn finish_lane_reorder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reorder) = self.lane_reorder.take() else {
            return;
        };
        if !reorder.dragging {
            self.select_lane_header(reorder.source.kind, reorder.source.lane, cx);
            return;
        }
        if !self.lane_reorder_position_valid(reorder.source, reorder.pointer_x, reorder.pointer_y) {
            if reorder.paused {
                let config = self.project.clone();
                self.history.resume(&config);
            }
            cx.notify();
            return;
        }
        let rows = self.lane_reorder_rows(reorder.source);
        let changed = if let Some(from) = reorder.source.kind.overlay_track(reorder.source.lane) {
            let available = rows
                .iter()
                .filter_map(|row| row.kind.overlay_track(row.lane))
                .collect::<Vec<_>>();
            edits::reorder_overlay_track(&mut self.project, &available, from, reorder.target_index)
        } else {
            rows.get(reorder.target_index).is_some_and(|target| {
                self.project.timeline.as_mut().is_some_and(|timeline| {
                    edits::reorder_track_lane(
                        timeline,
                        reorder.source.kind,
                        reorder.source.lane,
                        target.lane,
                    )
                })
            })
        };
        if changed {
            self.project_changed(window, cx);
            self.note_edit("reorder-lane", Some(reorder.source.kind));
        }
        if reorder.paused {
            let config = self.project.clone();
            self.history.resume(&config);
        }
        cx.notify();
    }

    /// Ends a held timeline gesture before undo or redo moves the history
    /// under it. A drag that moved commits as one entry, so the undo reverts
    /// that drag; a press that never moved and a lane reorder are dropped.
    /// Left live, either would apply its next move by a segment index or lane
    /// from before the undo.
    fn end_timeline_gesture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_pending_clip_drop(cx);
        if self.drag.is_some_and(|drag| drag.moved) {
            self.drag_mouse_up(window, cx);
        } else if let Some(drag) = self.drag.take() {
            self.drag_snap_targets = snap::SnapTargets::default();
            self.drag_snap_time = None;
            self.clip_draft = None;
            if matches!(drag.kind, DragKind::TransitionDuration { .. }) {
                self.transition_drag_base = None;
            }
            if drag.paused {
                let config = self.project.clone();
                self.history.resume(&config);
            }
        }
        self.cancel_lane_reorder(cx);
    }

    fn cancel_lane_reorder(&mut self, cx: &mut Context<Self>) {
        let Some(reorder) = self.lane_reorder.take() else {
            return;
        };
        if reorder.paused {
            let config = self.project.clone();
            self.history.resume(&config);
        }
        cx.notify();
    }

    pub(crate) fn lane_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.range.pending_add.take() else {
            return;
        };
        if matches!(self.scrub, Some(Scrub::Range { .. })) {
            return;
        }
        self.scrub = None;
        self.add_in_empty_lane(pending, window, cx);
        cx.notify();
    }

    fn add_in_empty_lane(
        &mut self,
        pending: timeline_tools::PendingAdd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let timeline_tools::PendingAdd {
            kind,
            lane,
            time,
            secs_per_pixel,
        } = pending;
        match kind {
            TrackKind::Image => self.import_image_for_lane(lane, time, window, cx),
            TrackKind::Style => self.add_style_at(lane, time, window, cx),
            TrackKind::Audio => self.open_audio_picker(lane, time, window, cx),
            TrackKind::Caption => {
                let length = (1.0_f64).max(secs_per_pixel * 80.);
                if self.add_caption_at(time, length, true, window, cx) {
                    self.seek_to_time(time, cx);
                    self.view.preview_time = None;
                }
            }
            TrackKind::Keyboard => self.key_lane_pressed(time, window, cx),
            TrackKind::Text | TrackKind::Shape | TrackKind::Mask | TrackKind::Scene => {
                self.add_segment_at_click(kind, lane, time, window, cx);
            }
            _ => {}
        }
    }

    /// `newSegmentDetails()` plus `createSegment` (`TL/ZoomTrack.tsx:104-295`).
    /// The ghost the track already draws is where the segment lands; the press
    /// arms a drag that stretches its end until the button comes up.
    fn begin_gap_create(
        &mut self,
        kind: TrackKind,
        secs_per_pixel: f64,
        down_x: f32,
        viewport_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ghost = timeline::preview_time_from_x(down_x, viewport_width, self.view.transform)
            .and_then(|preview| {
                // The 3D lane's ghost is a four-second shot, not a
                // minimum-width box, and it never refuses a click: a press
                // inside a shot lands in the next free gap.
                match kind {
                    TrackKind::ThreeD => timeline::new_camera3d_ghost(&self.timeline, preview),
                    _ => timeline::new_gap_segment(&self.timeline, kind, preview, secs_per_pixel),
                }
                .map(|ghost| (preview, ghost))
            });
        let Some((preview, (start, end))) = ghost else {
            if kind == TrackKind::ThreeD {
                self.show_notice(tr::editor::window::no_room_for_3d_shot(), window, cx);
            }
            return;
        };
        let max = self
            .timeline
            .segments(kind)
            .iter()
            .find(|segment| start <= segment.start)
            .map_or(self.total_duration(), |segment| segment.start);
        let min_duration = if kind == TrackKind::ThreeD {
            crate::editor_panels::CAMERA3D_MIN_SHOT_DURATION
        } else {
            timeline::new_segment_min_duration(secs_per_pixel)
        };

        self.history.pause();
        self.arm_drag_snap(kind, None);
        self.drag = Some(Drag {
            track: kind,
            index: 0,
            kind: DragKind::CreateZoom {
                base_start: start,
                base_end: end,
                max,
                min_duration,
                created: None,
            },
            down_x,
            origin_x: Some(down_x),
            moved: false,
            threshold: 0.,
            selects_on_click: false,
            shift: false,
            multi: false,
            press_time: preview,
            paused: true,
        });
        cx.notify();
    }

    /// Every edge a live drag can magnetise onto: the playhead, zero, the
    /// total duration, and every other segment's edges across every track.
    /// Gathered once when the drag arms; Shift bypasses them.
    fn arm_drag_snap(&mut self, kind: TrackKind, exclude: Option<usize>) {
        let mut targets = vec![0.0, self.playhead];
        // A clip trim moves every box after it, so downstream clip edges and
        // the total are not stable targets for one; the overlay tracks keep
        // absolute times and are.
        if kind != TrackKind::Clip {
            targets.push(self.total_duration());
        }
        for track in [
            TrackKind::Style,
            TrackKind::Image,
            TrackKind::Clip,
            TrackKind::Caption,
            TrackKind::Keyboard,
            TrackKind::Text,
            TrackKind::Shape,
            TrackKind::Mask,
            TrackKind::Audio,
            TrackKind::Zoom,
            TrackKind::ThreeD,
            TrackKind::Scene,
        ] {
            if kind == TrackKind::Clip && track == TrackKind::Clip {
                continue;
            }
            for (index, segment) in self.timeline.segments(track).iter().enumerate() {
                if track == kind && Some(index) == exclude {
                    continue;
                }
                targets.push(segment.start);
                targets.push(segment.end);
            }
        }
        self.drag_snap_targets = snap::SnapTargets::new(targets);
        self.drag_snap_time = None;
    }

    /// Snap `value` to the nearest armed target within [`DRAG_SNAP_PX`].
    fn snap_dragged_time(
        &self,
        value: f64,
        secs_per_pixel: f64,
        disabled: bool,
    ) -> (f64, Option<f64>) {
        if disabled {
            return (value, None);
        }
        let radius = DRAG_SNAP_PX * secs_per_pixel;
        match self.drag_snap_targets.nearest(value, radius) {
            Some(target) => (target, Some(target)),
            None => (value, None),
        }
    }

    /// A pointer move with a segment drag live. Runs off the root's handler, so
    /// a drag that leaves its own row keeps tracking -- which is what
    /// `createEventListenerMap(window, ...)` gives the source.
    pub(crate) fn drag_mouse_move(
        &mut self,
        x: f32,
        snap_disabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        // The promotion: `Math.abs(event.clientX - downEvent.clientX) > 2`,
        // capturing `initialMouseX` the first time it holds.
        if matches!(drag.kind, DragKind::ClipBody(_)) {
            self.move_clip_body(x, window, cx);
            return;
        }
        if (x - drag.down_x).abs() > drag.threshold && !drag.moved {
            drag.moved = true;
            if drag.origin_x.is_none() {
                drag.origin_x = Some(x);
            }
        }
        // `origin_x` *is* the promotion marker on every drag with a threshold:
        // it is only filled in once the pointer has passed it.
        let Some(origin_x) = drag.origin_x else {
            return;
        };
        let drag = *drag;

        let viewport_width: f32 = window.viewport_size().width.into();
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let delta = (x - origin_x) as f64 * secs_per_pixel;

        match drag.kind {
            DragKind::ClipBody(_) => {}
            DragKind::Move { start, end, bounds } => {
                let raw = bounds.clamp(delta);
                let mut shift = raw;
                let mut engaged = None;
                if !snap_disabled {
                    let radius = DRAG_SNAP_PX * secs_per_pixel;
                    if let Some((adjustment, target)) =
                        self.drag_snap_targets
                            .move_adjustment(start + raw, end + raw, radius)
                    {
                        let snapped = bounds.clamp(raw + adjustment);
                        if (snapped - (raw + adjustment)).abs() < 1e-9 {
                            shift = snapped;
                            engaged = Some(target);
                        }
                    }
                }
                self.drag_snap_time = engaged;
                let (track, index) = (drag.track, drag.index);
                self.edit_live(
                    track,
                    index,
                    |timeline| {
                        edits::move_segment(timeline, track, index, start + shift, end + shift)
                    },
                    cx,
                );
            }
            DragKind::TrimStart { start, bounds } => {
                let (snapped, engaged) =
                    self.snap_dragged_time(start + delta, secs_per_pixel, snap_disabled);
                let next = bounds.clamp(snapped);
                self.drag_snap_time = engaged.filter(|target| (target - next).abs() < 1e-9);
                let (track, index) = (drag.track, drag.index);
                if self.edit_live(
                    track,
                    index,
                    |timeline| edits::set_segment_start(timeline, track, index, next),
                    cx,
                ) {
                    self.set_preview_time(next);
                }
            }
            DragKind::TrimEnd { end, bounds } => {
                let (snapped, engaged) =
                    self.snap_dragged_time(end + delta, secs_per_pixel, snap_disabled);
                let next = bounds.clamp(snapped);
                self.drag_snap_time = engaged.filter(|target| (target - next).abs() < 1e-9);
                let (track, index) = (drag.track, drag.index);
                if self.edit_live(
                    track,
                    index,
                    |timeline| edits::set_segment_end(timeline, track, index, next),
                    cx,
                ) {
                    self.set_preview_time(next);
                }
            }
            DragKind::TransitionDuration {
                index,
                initial,
                grow,
                kind,
                ..
            } => {
                if drag.moved {
                    self.drag_transition(index, (initial, grow * delta), kind, cx);
                }
            }
            DragKind::ClipTrimStart { start } => {
                self.clip_trim(
                    drag.index,
                    start,
                    delta,
                    true,
                    secs_per_pixel,
                    snap_disabled,
                    window,
                    cx,
                );
            }
            DragKind::ClipTrimEnd { end } => {
                self.clip_trim(
                    drag.index,
                    end,
                    delta,
                    false,
                    secs_per_pixel,
                    snap_disabled,
                    window,
                    cx,
                );
            }
            DragKind::CreateZoom {
                base_start,
                base_end,
                max,
                min_duration,
                created,
            } => {
                let delta_time = delta - (base_end - base_start);
                let new_end = base_end + delta_time;
                let (new_end, engaged) =
                    self.snap_dragged_time(new_end, secs_per_pixel, snap_disabled);
                let min_end = base_start + min_duration;
                let clamped = new_end.max(min_end).min(max.max(min_end));
                self.drag_snap_time = engaged.filter(|target| (target - clamped).abs() < 1e-9);
                match created {
                    None => {
                        let index =
                            self.create_gap_segment(drag.track, base_start, clamped, window, cx);
                        if let Some(drag) = self.drag.as_mut()
                            && let DragKind::CreateZoom { created, .. } = &mut drag.kind
                        {
                            *created = Some(index);
                        }
                    }
                    Some(index) => {
                        if delta_time < 0. {
                            return;
                        }
                        self.edit_live(
                            drag.track,
                            index,
                            |timeline| edits::set_segment_end(timeline, drag.track, index, clamped),
                            cx,
                        );
                    }
                }
            }
        }
    }

    /// The clip handles' shared update (`TL/ClipTrack.tsx:1186-1213,
    /// 1319-1348`). `delta` is already in output seconds; the recording domain
    /// is `delta * timescale`.
    #[allow(clippy::too_many_arguments)]
    fn clip_trim(
        &mut self,
        index: usize,
        anchor: f64,
        delta: f64,
        start_edge: bool,
        secs_per_pixel: f64,
        snap_disabled: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let Some(segment) = timeline.segments.get(index) else {
            return;
        };
        let timescale = segment.timescale;
        let segment_start = segment.start;
        let requested = anchor + delta * timescale;
        let displays = self.clip_display_durations.clone();
        let recording = self.recording_duration;

        let clamped = if start_edge {
            edits::clip_trim_start(
                timeline,
                index,
                requested,
                secs_per_pixel,
                &displays,
                recording,
            )
        } else {
            edits::clip_trim_end(
                timeline,
                index,
                requested,
                secs_per_pixel,
                &displays,
                recording,
            )
        };
        let Some(mut clamped) = clamped else { return };

        // The end handle is the one whose box edge moves on screen, so it is
        // the one that magnetises: project the edge into output time, snap it,
        // and map the snapped time back into the recording domain.
        self.drag_snap_time = None;
        if !start_edge && !snap_disabled && timescale > 0. {
            let box_start = self.timeline.clips.get(index).map_or(0., |clip| clip.start);
            let out_edge = box_start + (clamped - segment_start) / timescale;
            let (snapped_out, engaged) = self.snap_dragged_time(out_edge, secs_per_pixel, false);
            if let Some(target) = engaged
                && (snapped_out - out_edge).abs() > f64::EPSILON
                && let Some(timeline) = self.project.timeline.as_ref()
            {
                let requested = segment_start + (snapped_out - box_start) * timescale;
                if let Some(resnapped) = edits::clip_trim_end(
                    timeline,
                    index,
                    requested,
                    secs_per_pixel,
                    &displays,
                    recording,
                ) && (resnapped - requested).abs() < 1e-9
                {
                    clamped = resnapped;
                    self.drag_snap_time = Some(target);
                }
            } else if engaged.is_some() {
                self.drag_snap_time = engaged;
            }
        }

        // The ghost trim: the config stays untouched for the whole drag --
        // only this draft moves, exactly Blip's `draft_source_*`. Downstream
        // boxes hold still, the removed span is drawn as a gap, and the
        // commit happens once on release.
        let Some(segment) = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.segments.get(index))
        else {
            return;
        };
        self.clip_draft = Some(if start_edge {
            ClipDraft {
                index,
                start_edge,
                start: clamped,
                end: segment.end,
            }
        } else {
            ClipDraft {
                index,
                start_edge,
                start: segment.start,
                end: clamped,
            }
        });
        // The frame under the dragged edge: output `box_start + (edge -
        // original_start) / timescale` maps through the *unchanged* config to
        // the draft's source frame, so the preview scrubs the material being
        // trimmed without a commit.
        let box_start = self.timeline.clips.get(index).map_or(0., |clip| clip.start);
        self.set_preview_time(box_start + (clamped - segment_start) / timescale);
        cx.notify();
    }

    /// Blip's `video_segment_drag_layout` in Ghost mode, expressed as deltas
    /// over the frozen model boxes: the dragged edge follows the draft,
    /// shrinking opens a gap in place, growing pushes the boxes after it.
    fn ghost_clip_boxes(&self) -> Option<GhostClipLayout> {
        let draft = self.clip_draft?;
        let timeline = self.project.timeline.as_ref()?;
        let segment = timeline.segments.get(draft.index)?;
        let timescale = segment.timescale.max(0.0001);
        let original_out = (segment.end - segment.start) / timescale;
        let draft_out = (draft.end - draft.start) / timescale;
        let growth = draft_out - original_out;

        let mut boxes = Vec::with_capacity(self.timeline.clips.len());
        let mut gap = None;
        for (index, clip) in self.timeline.clips.iter().enumerate() {
            let range = match index.cmp(&draft.index) {
                std::cmp::Ordering::Less => (clip.start, clip.end),
                std::cmp::Ordering::Greater => {
                    (clip.start + growth.max(0.), clip.end + growth.max(0.))
                }
                std::cmp::Ordering::Equal => {
                    if growth >= 0. {
                        (clip.start, clip.end + growth)
                    } else if draft.start_edge {
                        gap = Some((clip.start, clip.start - growth));
                        (clip.start - growth, clip.end)
                    } else {
                        gap = Some((clip.start + draft_out, clip.end));
                        (clip.start, clip.start + draft_out)
                    }
                }
            };
            boxes.push(range);
        }
        Some((boxes, gap))
    }

    /// The model the timeline should *draw* this frame: the real one, or a
    /// clone with the clip boxes replaced by the ghost layout (mid-drag) or
    /// the release animation's eased positions.
    fn display_timeline_model(&self) -> Option<timeline::TimelineModel> {
        if let Some(draft) = self.clip_draft {
            let (boxes, gap) = self.ghost_clip_boxes()?;
            let mut model = self.timeline.clone();
            for (clip, (start, end)) in model.clips.iter_mut().zip(&boxes) {
                clip.start = *start;
                clip.end = *end;
            }
            if let Some(clip) = model.clips.get_mut(draft.index)
                && let timeline::SegmentDetail::Clip {
                    source_start,
                    source_duration,
                    ..
                } = &mut clip.detail
            {
                *source_start = draft.start;
                *source_duration = draft.end - draft.start;
            }
            model.clip_ghost_gap = gap;
            return Some(model);
        }
        let anim = self.clip_anim.as_ref()?;
        if anim.from.len() != self.timeline.clips.len() {
            return None;
        }
        let progress = (anim.started.elapsed().as_secs_f64()
            / CLIP_RESIZE_ANIM_DURATION.as_secs_f64())
        .clamp(0., 1.);
        if progress >= 1. {
            return None;
        }
        let eased = 1. - (1. - progress).powi(5);
        let mut model = self.timeline.clone();
        for (clip, (from_start, from_end)) in model.clips.iter_mut().zip(&anim.from) {
            clip.start = from_start + (clip.start - from_start) * eased;
            clip.end = from_end + (clip.end - from_end) * eased;
        }
        Some(model)
    }

    /// Commit the ghost draft once, then glide every box from where the drag
    /// left it to where the packed layout puts it -- Blip's
    /// `animate_video_timeline_resize`, 180ms of quintic ease-out.
    fn commit_clip_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.clip_draft.take() else {
            return;
        };
        let Some((from, _)) = self.ghost_clip_boxes_for(draft) else {
            return;
        };
        let committed = self.edit_timeline_project(
            |project| project.trim_clip_bounds(draft.index, draft.start, draft.end),
            window,
            cx,
        );
        if !committed {
            return;
        }
        self.note_edit("trim", Some(TrackKind::Clip));
        if from.len() != self.timeline.clips.len()
            || from
                .iter()
                .zip(&self.timeline.clips)
                .all(|((start, end), clip)| {
                    (start - clip.start).abs() < 1e-6 && (end - clip.end).abs() < 1e-6
                })
        {
            return;
        }
        self.clip_anim_generation += 1;
        let generation = self.clip_anim_generation;
        self.clip_anim = Some(ClipReleaseAnim {
            from,
            started: Instant::now(),
            generation,
        });
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(CLIP_RESIZE_ANIM_TICK).await;
                let keep = this
                    .update(cx, |this, cx| {
                        let Some(anim) = this.clip_anim.as_ref() else {
                            return false;
                        };
                        if anim.generation != generation {
                            return false;
                        }
                        let done = anim.started.elapsed() >= CLIP_RESIZE_ANIM_DURATION;
                        if done {
                            this.clip_anim = None;
                        }
                        cx.notify();
                        !done
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    /// Say why an action did nothing. A second notice replaces the first, and
    /// the timer only clears the message it was started for.
    pub(crate) fn show_notice(
        &mut self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice_seq += 1;
        let id = self.notice_seq;
        self.notice = Some(EditorNotice {
            id,
            message: message.into(),
        });
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(EDITOR_NOTICE_DURATION).await;
            this.update(cx, |this, cx| {
                if this.notice.as_ref().is_some_and(|notice| notice.id == id) {
                    this.notice = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn ghost_clip_boxes_for(&mut self, draft: ClipDraft) -> Option<GhostClipLayout> {
        self.clip_draft = Some(draft);
        let result = self.ghost_clip_boxes();
        self.clip_draft = None;
        result
    }
}

type GhostClipLayout = (Vec<(f64, f64)>, Option<(f64, f64)>);

/// One transient line under the player. The editor has no toast host -- the
/// screenshot editor's bubbles are its own -- and exactly one message at a
/// time is all any editor action needs to say.
pub(crate) struct EditorNotice {
    id: u64,
    message: SharedString,
}

/// How long a notice stays up.
const EDITOR_NOTICE_DURATION: Duration = Duration::from_millis(2500);

fn fresh_caption_source_id(project: &ProjectConfiguration, prefix: &str) -> String {
    use std::hash::{BuildHasher, Hasher};

    loop {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis())
            .unwrap_or_default();
        let random = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let id = format!("{prefix}-{millis}-{random:x}");
        if project
            .captions
            .as_ref()
            .is_none_or(|captions| captions.segments.iter().all(|segment| segment.id != id))
        {
            return id;
        }
    }
}

fn caption_cut_parts(
    project: &ProjectConfiguration,
    index: usize,
    split_output: f64,
    recording_durations: &[f64],
) -> Option<(
    usize,
    cap_project::CaptionSegment,
    cap_project::CaptionSegment,
)> {
    let timeline = project.timeline.as_ref()?;
    let track = timeline.caption_segments.get(index)?;
    let source_id = cap_project::source_caption_id(&track.id);
    let (source_index, source) = project
        .captions
        .as_ref()?
        .segments
        .iter()
        .enumerate()
        .find(|(_, segment)| segment.id == source_id)?;
    let source_range = Some((f64::from(source.start), f64::from(source.end)));
    let split_output =
        if let Some(offset) = project.caption_cut_offsets(index, recording_durations, None) {
            let fraction = (split_output - track.start) / (track.end - track.start);
            split_output - offset.at(fraction)
        } else {
            split_output
        };
    let (split_source, _) = crate::transcription::map_edited_time_to_source(
        split_output,
        timeline,
        recording_durations,
        source_range,
        source.recording_clip,
    )?;
    if split_source <= f64::from(source.start) || split_source >= f64::from(source.end) {
        return None;
    }
    let split_source = split_source as f32;
    let (head, tail) = source.split_at_source(split_source, &track.split_word_times);
    Some((source_index, head, tail))
}

struct CaptionTrim {
    offsets: Option<cap_project::CaptionDisplayOffsets>,
    split_word_times: Vec<[f32; 2]>,
    source_index: usize,
    source: cap_project::CaptionSegment,
    track_id: String,
}

impl CaptionTrim {
    fn apply(self, project: &mut ProjectConfiguration) -> Option<String> {
        let source = project
            .captions
            .as_mut()?
            .segments
            .get_mut(self.source_index)?;
        *source = self.source;
        if let Some(offsets) = self.offsets {
            let index = Self::selected_index(project, &self.track_id)?;
            let track = &mut project.timeline.as_mut()?.caption_segments[index];
            track.display_offsets = Some(offsets);
            track.split_word_times = self.split_word_times;
        }
        Some(self.track_id)
    }

    fn selected_index(project: &ProjectConfiguration, track_id: &str) -> Option<usize> {
        project
            .timeline
            .as_ref()?
            .caption_segments
            .iter()
            .position(|segment| segment.id == track_id)
    }
}

fn prepare_caption_trim(
    project: &ProjectConfiguration,
    index: usize,
    playhead: f64,
    recording_durations: &[f64],
    side: edits::TrimSide,
) -> Option<CaptionTrim> {
    let timeline = project.timeline.as_ref()?;
    let track = timeline.caption_segments.get(index)?;
    if !side.can_trim(TrackKind::Caption, track.start, track.end, playhead) {
        return None;
    }
    let (source_index, head, tail) =
        caption_cut_parts(project, index, playhead, recording_durations)?;
    let cut = tail.start;
    let (mut source, boundary) = match side {
        edits::TrimSide::Start => (tail, track.start.next_up()),
        edits::TrimSide::End => (head, track.end.next_down()),
    };
    if !source.words.is_empty()
        && let Some((_, mut prefix, suffix)) =
            caption_cut_parts(project, index, boundary, recording_durations)
    {
        let (cut_start, cut_end) = match side {
            edits::TrimSide::Start => (prefix.end, source.start),
            edits::TrimSide::End => (source.end, suffix.start),
        };
        if cut_start >= cut_end
            || project
                .captions
                .as_ref()?
                .segments
                .get(source_index)?
                .words
                .iter()
                .any(|word| word.start < cut_start && word.end > cut_end)
        {
            return None;
        }
        match side {
            edits::TrimSide::Start if !prefix.words.is_empty() => {
                source.start = prefix.start;
                prefix.words.append(&mut source.words);
                source.words = prefix.words;
            }
            edits::TrimSide::End if !suffix.words.is_empty() => {
                source.end = suffix.end;
                source.words.extend(suffix.words);
            }
            _ => {}
        }
        source.text = caption_text_from_words(&source.words);
    }
    let mut retained = track.clone();
    retained.display_offsets =
        project.caption_cut_offsets(index, recording_durations, Some(&source));
    if matches!(side, edits::TrimSide::Start) {
        retained.preserve_split_word_limit(&project.captions.as_ref()?.segments[source_index], cut);
    }
    let mut adjusted;
    let timeline = if retained.display_offsets.is_some() {
        adjusted = timeline.clone();
        adjusted.caption_segments[index] = retained;
        &adjusted
    } else {
        timeline
    };
    let projected = cap_project::derive_caption_track_segments(
        std::slice::from_ref(&source),
        timeline,
        recording_durations,
    );
    let mut previous = timeline
        .caption_segments
        .iter()
        .filter(|piece| cap_project::source_caption_id(&piece.id) == source.id);
    for after in &projected {
        let before = previous.next()?;
        if before.id != after.id
            || (before.id != track.id
                && serde_json::to_vec(before).ok()? != serde_json::to_vec(after).ok()?)
        {
            return None;
        }
    }
    if previous.next().is_some() {
        return None;
    }
    let piece = projected.into_iter().find(|piece| piece.id == track.id)?;
    let trimmed = match side {
        edits::TrimSide::Start => piece.start > track.start && piece.end == track.end,
        edits::TrimSide::End => piece.end < track.end && piece.start == track.start,
    };
    if !trimmed || !edits::caption_meets_minimum(piece.start, piece.end) {
        return None;
    }
    Some(CaptionTrim {
        offsets: piece.display_offsets,
        split_word_times: piece.split_word_times,
        source_index,
        source,
        track_id: piece.id,
    })
}

fn split_caption_segment(
    project: &mut ProjectConfiguration,
    index: usize,
    at: f64,
    recording_durations: &[f64],
) -> bool {
    let Some(track) = project
        .timeline
        .as_ref()
        .and_then(|timeline| timeline.caption_segments.get(index))
    else {
        return false;
    };
    let Some((source_index, head, mut tail)) =
        caption_cut_parts(project, index, track.start + at, recording_durations)
    else {
        return false;
    };
    let Some(captions) = project.captions.as_ref() else {
        return false;
    };
    let source = &captions.segments[source_index];
    let tail_prefix = if crate::transcription::is_manual_caption(source) {
        crate::transcription::MANUAL_CAPTION_PREFIX.trim_end_matches('-')
    } else {
        "cap-split"
    };
    let original_clip = track
        .projected_clip
        .or_else(|| track.display_offsets.map(|offset| offset.clip_index));
    let mut first = track.clone();
    let tail_offsets = if first
        .display_offsets
        .is_some_and(|offset| offset.stretch.is_none() && offset.split_padding.is_none())
        && first.anchor_caption_split(source)
    {
        first.display_offsets
    } else {
        first.retain_split_word_limits(source);
        first.display_offsets =
            project.caption_cut_offsets(index, recording_durations, Some(&head));
        project.caption_cut_offsets(index, recording_durations, Some(&tail))
    };
    let tail_id = fresh_caption_source_id(project, tail_prefix);
    let Some(timeline) = project.timeline.as_mut() else {
        return false;
    };
    let original = std::mem::replace(&mut timeline.caption_segments[index], first);
    if !edits::split_segment(timeline, TrackKind::Caption, index, at) {
        timeline.caption_segments[index] = original;
        return false;
    }
    timeline.caption_segments[index + 1].display_offsets = tail_offsets;
    timeline.caption_segments[index + 1].preserve_split_word_limit(source, tail.start);
    timeline.caption_segments[index + 1].id.clone_from(&tail_id);

    tail.id = tail_id;
    let parts = [head, tail];
    let projected =
        cap_project::derive_caption_track_segments(&parts, timeline, recording_durations);
    if !parts.iter().all(|part| {
        projected.iter().any(|piece| {
            cap_project::source_caption_id(&piece.id) == part.id
                && original_clip.is_none_or(|clip| piece.projected_clip == Some(clip))
                && edits::caption_meets_minimum(piece.start, piece.end)
        })
    }) {
        timeline
            .caption_segments
            .splice(index..=index + 1, [original]);
        return false;
    }
    let Some(captions) = project.captions.as_mut() else {
        return false;
    };
    let [head, tail] = &parts;
    let source = &captions.segments[source_index];
    let mut other_tails = Vec::new();
    for track in &mut timeline.caption_segments {
        let Some(offset) = track.display_offsets else {
            continue;
        };
        if cap_project::source_caption_id(&track.id) != head.id
            || original_clip == Some(offset.clip_index)
        {
            continue;
        }
        let has_piece = |id: &str| {
            projected.iter().any(|piece| {
                cap_project::source_caption_id(&piece.id) == id
                    && piece.projected_clip == Some(offset.clip_index)
            })
        };
        if !has_piece(&tail.id) {
            continue;
        }
        if has_piece(&head.id) {
            track.anchor_caption_split(source);
            let mut right = track.clone();
            right.id.clone_from(&tail.id);
            other_tails.push(right);
        } else {
            track.id.clone_from(&tail.id);
        }
    }
    timeline.caption_segments.extend(other_tails);
    let mut hidden_tails = Vec::new();
    for saved in &mut project.trimmed_captions {
        if cap_project::source_caption_id(&saved.track.id) != head.id {
            continue;
        }
        let origin: f64 = recording_durations
            .iter()
            .take(saved.recording_clip as usize)
            .sum();
        let cut = f64::from(head.end) - origin;
        let [start, end] = saved.piece_range.unwrap_or(saved.clip_range);
        if start >= cut {
            saved.track.id.clone_from(&tail.id);
        } else if end > cut {
            saved.track.anchor_caption_split(source);
            let mut right = saved.clone();
            right.track.id.clone_from(&tail.id);
            right.piece_range = Some([cut, end]);
            saved.piece_range = Some([start, cut]);
            hidden_tails.push(right);
        }
    }
    project.trimmed_captions.extend(hidden_tails);
    captions.segments.splice(source_index..=source_index, parts);
    true
}

fn delete_caption_segments(project: &mut ProjectConfiguration, indices: &[usize]) -> bool {
    let Some(timeline) = project.timeline.as_ref() else {
        return false;
    };
    let source_ids = indices
        .iter()
        .filter_map(|index| timeline.caption_segments.get(*index))
        .map(|segment| cap_project::source_caption_id(&segment.id).to_string())
        .collect::<Vec<_>>();
    let Some(timeline) = project.timeline.as_mut() else {
        return false;
    };
    if !edits::delete_segments(timeline, TrackKind::Caption, indices) {
        return false;
    }
    if let Some(captions) = project.captions.as_mut() {
        captions
            .segments
            .retain(|segment| !source_ids.contains(&segment.id));
    }
    true
}

impl EditorWindow {
    fn clamp_timeline_height(&self, value: f32, viewport_height: f32) -> f32 {
        EditorVerticalLayout::new(viewport_height, value).timeline_height
    }

    pub(crate) fn preferred_timeline_height(&self) -> f32 {
        if let Some(height) = self
            .shape_drag
            .as_ref()
            .and_then(|drag| drag.timeline_height)
        {
            return height;
        }
        self.timeline_height_override.unwrap_or_else(|| {
            DEFAULT_TIMELINE_HEIGHT
                + self.initial_timeline_rows.map_or(0., |initial| {
                    timeline::hug_height(self.timeline.rows.len()) - timeline::hug_height(initial)
                })
        })
    }

    fn edit_live(
        &mut self,
        track: TrackKind,
        index: usize,
        change: impl FnOnce(&mut TimelineConfiguration) -> bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return false;
        };
        if !change(timeline) {
            return false;
        }
        crate::library::release_fresh_blank(&self.project_path, cx);
        self.history.record(&self.project);
        let patched = self
            .project
            .timeline
            .as_ref()
            .is_some_and(|timeline| self.timeline.patch_segment_times(timeline, track, index));
        if patched {
            self.dismiss_transient_menus();
            self.refresh_blank_start(false);
        } else {
            self.rebuild_edited_timeline(cx);
        }
        self.publish_project();
        cx.notify();
        true
    }

    fn reveal_style_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if overlay_side_panel(window.viewport_size().width.into()) {
            self.panel_overlay_open = true;
            cx.notify();
        }
        self.switch_panel_tab(crate::editor_side_panel::PanelTab::Style, window, cx);
    }

    fn open_audio_picker(
        &mut self,
        lane: u32,
        at: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_panel_tab(crate::editor_side_panel::PanelTab::Style, window, cx);
        self.audio_picker_generation = self.audio_picker_generation.wrapping_add(1);
        self.audio_picker = Some(crate::editor_audio::AudioPicker::Add { lane });
        self.audio_picker_request = AudioImportRequest::new(
            crate::editor_audio::AudioPicker::Add { lane },
            self.audio_picker_generation,
            at,
            &self.project,
        );
        self.set_selection(None, cx);
        cx.notify();
    }

    pub(crate) fn open_audio_replace(&mut self, index: usize, cx: &mut Context<Self>) {
        self.audio_picker_generation = self.audio_picker_generation.wrapping_add(1);
        self.audio_picker = Some(crate::editor_audio::AudioPicker::Replace { index });
        self.audio_picker_request = AudioImportRequest::new(
            crate::editor_audio::AudioPicker::Replace { index },
            self.audio_picker_generation,
            self.playhead,
            &self.project,
        );
        cx.notify();
    }

    fn begin_audio_import(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AudioImportRequest> {
        self.audio_picker?;
        if self.audio_import_pending == Some(self.audio_picker_generation) {
            return None;
        }
        let request = self.audio_picker_request.as_ref()?;
        if !request.accepts(
            self.audio_picker,
            self.audio_picker_generation,
            &self.project,
        ) {
            self.close_stale_audio_picker(window, cx);
            return None;
        }
        let request = request.clone();
        self.audio_import_pending = Some(request.generation);
        cx.notify();
        Some(request)
    }

    fn close_stale_audio_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.audio_picker = None;
        self.audio_picker_request = None;
        self.show_notice(tr::editor::window::audio_segment_changed(), window, cx);
    }

    pub(crate) fn add_library_track(
        &mut self,
        id: &'static str,
        name: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.begin_audio_import(window, cx) else {
            return;
        };
        crate::library::release_fresh_blank(&self.project_path, cx);
        let project_path = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let imported = cx
                .background_executor()
                .spawn(
                    async move { crate::editor_audio::copy_library_track(&project_path, id, name) },
                )
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_audio_import(
                    request,
                    imported.map(|(path, name, duration)| {
                        Some(ImportedAudio {
                            path,
                            name,
                            duration,
                        })
                    }),
                    window,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn import_audio_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.begin_audio_import(window, cx) else {
            return;
        };
        self.import_audio_from_file(request, window, cx);
    }

    fn finish_audio_import(
        &mut self,
        request: AudioImportRequest,
        imported: Result<Option<ImportedAudio>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.audio_import_pending != Some(request.generation) {
            return;
        }
        self.audio_import_pending = None;
        if !request.accepts(
            self.audio_picker,
            self.audio_picker_generation,
            &self.project,
        ) {
            if self.audio_picker == Some(request.picker)
                && self.audio_picker_generation == request.generation
            {
                self.close_stale_audio_picker(window, cx);
            } else {
                cx.notify();
            }
            return;
        }
        let imported = match imported {
            Ok(Some(imported)) => imported,
            Ok(None) => {
                cx.notify();
                return;
            }
            Err(error) => {
                tracing::error!("importing audio failed: {error}");
                cx.notify();
                return;
            }
        };
        match request.picker {
            crate::editor_audio::AudioPicker::Add { lane } => {
                self.commit_audio_import(lane, request.at, imported, window, cx);
                self.seek_to_time(request.at, cx);
            }
            crate::editor_audio::AudioPicker::Replace { index } => {
                self.replace_audio_segment(
                    index,
                    imported.path,
                    imported.name,
                    imported.duration,
                    window,
                    cx,
                );
            }
        }
        self.audio_picker = None;
        cx.notify();
    }

    fn import_audio_from_file(
        &mut self,
        request: AudioImportRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project_path = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let source = crate::platform::open_file_panel_async(
                &[(tr::editor::window::audio_filter(), AUDIO_IMPORT_EXTENSIONS)],
                None,
                cx,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let source = crate::platform::open_audio_panel();
            let imported = match source {
                Some(source)
                    if this
                        .update_in(cx, |this, _, cx| {
                            let accepted = this.audio_import_pending == Some(request.generation)
                                && request.accepts(
                                    this.audio_picker,
                                    this.audio_picker_generation,
                                    &this.project,
                                );
                            if accepted {
                                crate::library::release_fresh_blank(&this.project_path, cx);
                            }
                            accepted
                        })
                        .unwrap_or(false) =>
                {
                    cx.background_executor()
                        .spawn(async move { import_audio_file(&project_path, &source) })
                        .await
                        .map(Some)
                }
                Some(_) | None => Ok(None),
            };
            this.update_in(cx, |this, window, cx| {
                this.finish_audio_import(request, imported, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn replace_audio_segment(
        &mut self,
        index: usize,
        path: String,
        name: String,
        duration: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.edit(
            |timeline| replace_audio_asset(timeline, index, path, name, duration),
            window,
            cx,
        );
        if changed {
            self.note_edit("replace-audio", Some(TrackKind::Audio));
        }
    }

    /// Generated zooms become the first history entry rather than an undo
    /// step, so undo cannot strip them from a recording that opened with them.
    pub(crate) fn apply_pending_auto_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.project.auto_zoom_pending {
            return;
        }
        let path = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let clicks = cx
                .background_executor()
                .spawn(async move { load_recording_clicks(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.land_pending_auto_zoom(&clicks, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn land_pending_auto_zoom(
        &mut self,
        clicks: &[Vec<cap_project::CursorClickEvent>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project.auto_zoom_pending || !self.project_ready() {
            return;
        }
        if self.keep_edit_under_look_preview() {
            self.publish_project();
        }
        let untouched = self.history.is_untouched();
        let settings = crate::store::GeneralSettings::load();
        let amount = f64::from(settings.zoom_amount_for(self.project.auto_zoom_version));
        let generated = edits::settle_pending_auto_zoom(
            &mut self.project,
            clicks,
            !untouched,
            settings.auto_zoom_on_clicks,
            amount,
        );
        if generated {
            self.history = ProjectHistory::new(self.project.clone());
        } else {
            self.history
                .amend_all(|entry| entry.auto_zoom_pending = false);
        }
        if generated {
            self.tracks = TrackLanes::from_project(&self.project, self.has_camera);
            self.rebuild_timeline();
            self.publish_project();
            self.note_edit("auto-zoom-on-open", Some(TrackKind::Zoom));
        }
        // Blank projects start with `auto_zoom_pending` from `for_new_project`
        // and settle it on open with no user edit, so only a save that actually
        // generated zoom segments releases a fresh blank mark.
        self.schedule_save_inner(generated, window, cx);
        cx.notify();
        window.refresh();
    }

    /// `handleGenerateZoomSegments` (`TL/ZoomTrack.tsx:84-93`): read the
    /// recorded clicks off the bundle, run the auto-zoom pass, and land the
    /// result as the zoom track.
    pub(crate) fn generate_auto_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating_auto_zoom {
            return;
        }
        self.generating_auto_zoom = true;
        self.auto_zoom_message = None;
        cx.notify();
        let path = self.project_path.clone();
        let version = self.project.auto_zoom_version;
        let amount = new_zoom_amount(version);
        cx.spawn_in(window, async move |this, cx| {
            let clicks = cx
                .background_executor()
                .spawn(async move { load_recording_clicks(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.generating_auto_zoom = false;
                this.hovering_generate_zoom = false;
                edits::ensure_timeline(&mut this.project, &this.clip_display_durations);
                let segments = this
                    .project
                    .timeline
                    .as_ref()
                    .map_or_else(Vec::new, |timeline| {
                        edits::generate_zoom_segments_for_timeline(
                            &clicks, timeline, amount, version,
                        )
                    });
                if segments.is_empty() {
                    tracing::info!("auto zoom produced no segments");
                    this.auto_zoom_message = Some(tr::editor::window::zoom_lane::no_clicks);
                    cx.notify();
                    return;
                }
                let applied = this.edit(
                    |timeline| {
                        timeline.zoom_segments = segments;
                        true
                    },
                    window,
                    cx,
                );
                if applied {
                    this.note_edit("generate-zoom", Some(TrackKind::Zoom));
                }
            })
            .ok();
        })
        .detach();
    }

    fn create_gap_segment(
        &mut self,
        kind: TrackKind,
        start: f64,
        end: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        edits::ensure_timeline(&mut self.project, &self.clip_display_durations);
        let auto_zoom_version = self.project.auto_zoom_version;
        let mut index = 0;
        self.edit(
            |timeline| {
                index = match kind {
                    // A shot arrives as a complete look, blur included, the
                    // same one the ghost's label promised.
                    TrackKind::ThreeD => edits::insert_camera3d_segment(
                        timeline,
                        crate::editor_panels::new_camera3d_shot(start, end),
                    ),
                    _ => edits::insert_zoom_segment(
                        timeline,
                        start,
                        end,
                        new_zoom_amount(auto_zoom_version),
                    ),
                };
                true
            },
            window,
            cx,
        );
        if kind == TrackKind::ThreeD {
            self.sidebar.editing_end_pose = false;
            self.seek_camera3d_pose(index, false, cx);
        }
        self.set_selection(Some(Selection::single(kind, index)), cx);
        index
    }

    fn add_segment_at_click(
        &mut self,
        kind: TrackKind,
        lane: u32,
        time: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            return;
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let total = self.total_duration();
        let length = (1.0_f64).max(secs_per_pixel * 80.);
        if length <= 0.0 {
            return;
        }
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let placement = match kind {
            TrackKind::Text => {
                let lane_segments: Vec<_> = timeline
                    .text_segments
                    .iter()
                    .filter(|segment| segment.track == lane)
                    .cloned()
                    .collect();
                edits::place_segment_at_time(&lane_segments, time, length, total)
            }
            TrackKind::Mask => {
                let lane_segments: Vec<_> = timeline
                    .mask_segments
                    .iter()
                    .filter(|segment| segment.track == lane)
                    .cloned()
                    .collect();
                edits::place_segment_at_time(&lane_segments, time, length, total)
            }
            TrackKind::Shape => {
                let lane_segments: Vec<_> = timeline
                    .shape_segments
                    .iter()
                    .filter(|segment| segment.track == lane)
                    .cloned()
                    .collect();
                edits::place_segment_at_time(&lane_segments, time, length, total)
            }
            TrackKind::Scene => timeline::new_scene_segment(&self.timeline, time),
            _ => None,
        };
        let Some((start, end)) = placement else {
            return;
        };
        match kind {
            TrackKind::Text => self.tracks.text = self.tracks.text.max(lane + 1),
            TrackKind::Mask => self.tracks.mask = self.tracks.mask.max(lane + 1),
            TrackKind::Shape => self.tracks.shape = self.tracks.shape.max(lane + 1),
            TrackKind::Scene => self.tracks.scene = true,
            _ => {}
        }
        let new_shape =
            (kind == TrackKind::Shape).then(|| self.new_shape_segment(start, end, lane));
        let reveal = new_shape
            .as_ref()
            .map(|shape| (shape.animation_in_duration, shape.animation_out_duration));
        let mut index = 0;
        let inserted = self.edit(
            |timeline| {
                index = match kind {
                    TrackKind::Text => edits::insert_text_segment(
                        timeline,
                        crate::style_presets::new_text_segment(start, end, lane),
                    ),
                    TrackKind::Shape => match new_shape {
                        Some(shape) => edits::insert_shape_segment(timeline, shape),
                        None => return false,
                    },
                    TrackKind::Mask => edits::insert_mask_segment(
                        timeline,
                        crate::style_presets::new_mask_segment(start, end, lane),
                    ),
                    TrackKind::Scene => edits::insert_scene_segment(
                        timeline,
                        edits::default_scene_segment(start, end),
                    ),
                    _ => return false,
                };
                true
            },
            window,
            cx,
        );
        if !inserted {
            return;
        }
        self.set_selection(Some(Selection::single(kind, index)), cx);
        if kind == TrackKind::Text {
            self.reveal_style_panel(window, cx);
        }
        let target = match reveal {
            Some((animation_in, animation_out)) => {
                crate::editor_shapes::reveal_time(time, start, end, animation_in, animation_out)
            }
            None => time.clamp(start, end),
        };
        self.seek_to_time(target, cx);
        self.view.preview_time = None;
        self.audio_picker = None;
        self.note_edit("add-track", Some(kind));
    }

    pub(crate) fn add_caption_at(
        &mut self,
        time: f64,
        length: f64,
        centered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let durations = self.clip_display_durations.clone();
        if !edits::ensure_timeline(&mut self.project, &durations) {
            return false;
        }
        let total = self.total_duration();
        let length = length.min(total);
        let desired = if centered { time } else { time + length / 2.0 };
        let placement = self.project.timeline.as_ref().and_then(|timeline| {
            edits::find_placement(&timeline.caption_segments, desired, length, total)
        });
        let id = fresh_caption_source_id(
            &self.project,
            crate::transcription::MANUAL_CAPTION_PREFIX.trim_end_matches('-'),
        );
        let showed_track = self.tracks.caption;
        self.tracks.caption = true;
        let mut added = false;
        if let Some((start, end)) = placement {
            self.edit_timeline_project(
                |project| {
                    added = edits::add_caption_segment(
                        project,
                        start..end,
                        id.clone(),
                        tr::editor::tabs::captions::new_caption(),
                        &durations,
                    )
                    .is_some();
                    added
                },
                window,
                cx,
            );
        }
        if !added {
            self.tracks.caption = showed_track;
            self.show_notice(tr::editor::window::no_room_for_caption(), window, cx);
            return false;
        }
        let index = self.project.timeline.as_ref().and_then(|timeline| {
            timeline
                .caption_segments
                .iter()
                .position(|segment| cap_project::source_caption_id(&segment.id) == id)
        });
        if let Some(index) = index {
            self.set_selection(Some(Selection::single(TrackKind::Caption, index)), cx);
            self.reveal_style_panel(window, cx);
        }
        self.note_edit("add-caption", Some(TrackKind::Caption));
        true
    }

    /// A shortcut written out (`cmd+shift+p`) always shows as its keys,
    /// whatever "Show as" says.
    pub(crate) fn add_typed_keys(
        &mut self,
        input: &str,
        at: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = cap_project::manual_key_text(input);
        if text.trim().is_empty() {
            return false;
        }
        let split = crate::editor_tabs::keyboard_settings(&self.project).typing_split;
        let runs = cap_project::manual_key_runs(&text, &split);
        let Some(length) = runs.last().map(|run| run.offset + run.length) else {
            return false;
        };
        let start = at;
        let Some((_, end)) = self.add_manual_keys(start + length / 2.0, &runs, false, window, cx)
        else {
            return false;
        };
        self.seek_to_time((end + 0.15).min(self.total_duration()), cx);
        true
    }

    /// Adds key presses by hand around `time`: `runs` back to back, each
    /// striking its own text, and returns where they landed. `select` opens
    /// the first one's panel.
    fn add_manual_keys(
        &mut self,
        time: f64,
        runs: &[cap_project::ManualKeyRun],
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(f64, f64)> {
        let requested = runs.last().map(|run| run.offset + run.length)?;
        let durations = self.clip_display_durations.clone();
        if !edits::ensure_timeline(&mut self.project, &durations) {
            return None;
        }
        let total = self.total_duration();
        let length = requested.min(total);
        let placement = self.project.timeline.as_ref().and_then(|timeline| {
            edits::find_placement(&timeline.keyboard_segments, time, length, total)
        });
        let Some((start, end)) = placement else {
            self.show_notice(tr::editor::window::no_room_for_key(), window, cx);
            return None;
        };
        let next = self.project.timeline.as_ref().map_or(0, |timeline| {
            timeline
                .keyboard_segments
                .iter()
                .filter_map(|segment| {
                    segment
                        .id
                        .strip_prefix(cap_project::MANUAL_KEYBOARD_PREFIX)?
                        .parse::<u64>()
                        .ok()
                })
                .max()
                .map_or(0, |last| last + 1)
        });
        let id = format!("{}{next}", cap_project::MANUAL_KEYBOARD_PREFIX);
        let spans = manual_run_spans(runs, start, end);
        let showed_track = self.tracks.keyboard;
        self.tracks.keyboard = true;
        let added = self.edit_timeline_project(
            |project| {
                let keyboard = project
                    .keyboard
                    .get_or_insert_with(cap_project::KeyboardData::default);
                keyboard.settings.enabled = true;
                let Some(timeline) = project.timeline.as_mut() else {
                    return false;
                };
                for (index, (run, &(run_start, run_end))) in runs.iter().zip(&spans).enumerate() {
                    let segment = cap_project::KeyboardTrackSegment {
                        id: if index == 0 {
                            id.clone()
                        } else {
                            format!(
                                "{}{}",
                                cap_project::MANUAL_KEYBOARD_PREFIX,
                                next + index as u64
                            )
                        },
                        start: run_start,
                        end: run_end,
                        display_text: run.text.clone(),
                        keys: manual_run_keys(run, run_end - run_start),
                        fade_duration_override: None,
                        position_override: None,
                        color_override: None,
                        background_color_override: None,
                        font_size_override: None,
                        uppercase_override: None,
                    };
                    let at = timeline
                        .keyboard_segments
                        .partition_point(|other| other.start <= run_start);
                    timeline.keyboard_segments.insert(at, segment);
                }
                true
            },
            window,
            cx,
        );
        if !added {
            self.tracks.keyboard = showed_track;
            return None;
        }
        if select {
            let index = self.project.timeline.as_ref().and_then(|timeline| {
                timeline
                    .keyboard_segments
                    .iter()
                    .position(|segment| segment.id == id)
            });
            if let Some(index) = index {
                self.set_selection(Some(Selection::single(TrackKind::Keyboard, index)), cx);
            }
        }
        self.note_edit("add-keyboard", Some(TrackKind::Keyboard));
        Some((start, end))
    }

    fn move_timeline_pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.clip_drag_outside(event.position, window, cx) {
            return;
        }
        self.timeline_mouse_move(event, window, cx);
        self.drag_mouse_move(
            f32::from(event.position.x),
            event.modifiers.shift,
            window,
            cx,
        );
    }

    fn release_timeline_pointer(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.clip_drag_outside(event.position, window, cx) {
            self.move_clip_body(f32::from(event.position.x), window, cx);
        }
        self.drag_mouse_up(window, cx);
    }

    /// `finish(e)`: resume the history, and -- if the drag never promoted --
    /// select instead, which also moves the playhead
    /// (`props.handleUpdatePlayhead(e)`).
    pub(crate) fn drag_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drag_snap_targets = snap::SnapTargets::default();
        self.drag_snap_time = None;
        let Some(drag) = self.drag.take() else {
            self.clip_draft = None;
            return;
        };
        if let DragKind::ClipBody(body) = drag.kind
            && drag.moved
        {
            self.finish_clip_body(drag, body, window, cx);
            return;
        }
        let transition_drag = matches!(drag.kind, DragKind::TransitionDuration { .. });
        if transition_drag {
            self.transition_drag_base = None;
            if drag.moved {
                self.view.preview_time = None;
                self.emit_preview_frame();
            }
        }

        // The ghost trim's single commit, before the history resume below so
        // the resumed snapshot records the committed config.
        if matches!(
            drag.kind,
            DragKind::ClipTrimStart { .. } | DragKind::ClipTrimEnd { .. }
        ) {
            self.commit_clip_draft(window, cx);
        }

        if let DragKind::CreateZoom {
            base_start,
            base_end,
            created,
            ..
        } = drag.kind
        {
            // "If no movement, create a default 1-second segment"
            // (`TL/ZoomTrack.tsx:284-287`) -- `initialEndTime` is the ghost's
            // own end, which is where the drawn `+` box already was.
            if created.is_none() {
                self.create_gap_segment(drag.track, base_start, base_end, window, cx);
            }
        } else if !drag.moved && drag.selects_on_click {
            let selection = edits::click_selection(
                self.selection.as_ref(),
                drag.track,
                drag.index,
                drag.shift,
                drag.multi,
            );
            self.set_selection(selection, cx);
            self.seek_to_time(drag.press_time, cx);
        }

        if drag.moved && drag.track == TrackKind::Caption {
            if !self
                .project
                .save_caption_display_timing(drag.index, &self.clip_display_durations)
            {
                crate::transcription::write_caption_edit_to_source(
                    &mut self.project,
                    drag.index,
                    &self.clip_display_durations,
                );
            }
            self.synchronize_caption_track(false);
            self.rebuild_timeline();
            self.publish_project();
        }

        if drag.paused {
            let config = self.project.clone();
            self.history.resume(&config);
        }
        if drag.moved {
            self.schedule_save(window, cx);
        }

        if matches!(
            drag.kind,
            DragKind::ClipTrimStart { .. }
                | DragKind::ClipTrimEnd { .. }
                | DragKind::TransitionDuration { .. }
        ) {
            self.on_handle_released(cx);
        }

        self.note_edit(
            match (drag.moved, drag.kind) {
                (_, DragKind::CreateZoom { .. }) => "create",
                (true, DragKind::TransitionDuration { .. }) => "clip-transition",
                (true, DragKind::Move { .. }) => "move",
                (true, _) => "trim",
                (false, _) => "select",
            },
            Some(drag.track),
        );
        cx.notify();
    }

    /// `onHandleReleased` (`TL/ClipTrack.tsx:549-559`): a trim that shortened
    /// the project below the viewport pulls the viewport back over it.
    /// `normalizeClipTransitions` is the other half and is a no-op here --
    /// `effective_transition` already clamps a transition against the clips it
    /// joins on every read.
    fn on_handle_released(&mut self, cx: &mut Context<Self>) {
        let total = self.total_duration();
        let transform = self.view.transform;
        if transform.position + transform.zoom > total + 4. {
            let origin = self.view.preview_time.unwrap_or(self.playhead);
            self.view.transform.update_zoom(total, origin, total);
            self.note_transform("trim", Some(origin));
            cx.notify();
        }
    }

    /// The pointer over a track row: which segment it is on (the `group-hover`
    /// that reveals the trim handles) and, in split mode, where the cut would
    /// land (`splitPreview`, `TL/ClipTrack.tsx:827-838`).
    fn track_hover(
        &mut self,
        kind: TrackKind,
        lane: u32,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_some() {
            return;
        }
        let window_x = f32::from(event.position.x);
        let viewport_width: f32 = window.viewport_size().width.into();
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let x = self.content_x(window_x);
        let position = self.view.transform.position;
        let hit = edits::hit_test(
            &timeline::drawn_segments(kind, self.timeline.segments(kind), secs_per_pixel),
            lane,
            x,
            position,
            secs_per_pixel,
        );

        let hovered = match hit {
            Hit::Body { index } | Hit::Handle { index, .. } => Some((kind, lane, index)),
            Hit::Empty => None,
        };
        let mut changed = false;
        if self.hovered_segment != hovered {
            self.hovered_segment = hovered;
            changed = true;
        }
        let scene_preview_time = (kind == TrackKind::Scene && matches!(hit, Hit::Empty))
            .then(|| timeline::preview_time_from_x(window_x, viewport_width, self.view.transform))
            .flatten();
        if self.scene_preview_time != scene_preview_time {
            self.scene_preview_time = scene_preview_time;
            changed = true;
        }

        let preview = match (self.split_mode, kind, hit) {
            (true, TrackKind::Clip, Hit::Body { index } | Hit::Handle { index, .. }) => {
                self.split_preview_at(index, x, secs_per_pixel, event.modifiers.alt)
            }
            (true, _, Hit::Body { index } | Hit::Handle { index, .. }) => {
                self.timeline.segments(kind).get(index).and_then(|segment| {
                    non_clip_split_preview(kind, segment, position, x, secs_per_pixel)
                })
            }
            _ => None,
        };
        if self.split_preview != preview {
            self.split_preview = preview;
            changed = true;
        }
        if changed {
            self.invalidate_hover_chrome(cx);
        }
    }

    /// `splitTimeAt(e)` (`TL/ClipTrack.tsx:666-682`): the pointer's output
    /// time, snapped to the nearest boundary unless Alt is held.
    fn split_preview_at(
        &self,
        index: usize,
        x: f64,
        secs_per_pixel: f64,
        alt: bool,
    ) -> Option<(f64, bool)> {
        let clip = self.timeline.clips.get(index)?;
        let timeline = self.project.timeline.as_ref()?;
        let raw = self.view.transform.position + x * secs_per_pixel;
        Some(edits::split_time_at(
            raw,
            clip.start,
            clip.end,
            SPLIT_SNAP_PX * secs_per_pixel,
            timeline,
            self.playhead,
            alt,
        ))
    }

    /// A press in split mode. On a clip it is `splitClipSegment(time, i)` with
    /// the snapped output time; on every other track it is that track's own
    /// `split*Segment(i, localTime)` with a plain fraction of the box
    /// (`TL/ZoomTrack.tsx:531-543`, `TL/MaskTrack.tsx:391-399`).
    #[allow(clippy::too_many_arguments)]
    fn split_at_pointer(
        &mut self,
        kind: TrackKind,
        index: usize,
        x: f64,
        secs_per_pixel: f64,
        alt: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if kind == TrackKind::Clip {
            let Some((time, _)) = self.split_preview_at(index, x, secs_per_pixel, alt) else {
                return;
            };
            if self.edit(
                |timeline| edits::split_clip_segment(timeline, time, Some(index)),
                window,
                cx,
            ) {
                self.set_selection(None, cx);
                self.note_edit("split", Some(TrackKind::Clip));
            }
            return;
        }
        if kind == TrackKind::ThreeD {
            let Some(segment) = self.timeline.segments(kind).get(index) else {
                return;
            };
            let left = (segment.start - self.view.transform.position) / secs_per_pixel;
            let width = (segment.end - segment.start) / secs_per_pixel;
            if width <= 0. {
                return;
            }
            let local = ((x - left) / width) * (segment.end - segment.start);
            if self.edit(
                |timeline| split_camera3d_segment(timeline, index, local),
                window,
                cx,
            ) {
                self.set_selection(None, cx);
                self.note_edit("split", Some(kind));
            }
            return;
        }
        let Some(segment) = self.timeline.segments(kind).get(index) else {
            return;
        };
        let left = (segment.start - self.view.transform.position) / secs_per_pixel;
        let width = (segment.end - segment.start) / secs_per_pixel;
        if width <= 0. {
            return;
        }
        let local = ((x - left) / width) * (segment.end - segment.start);
        let split = if kind == TrackKind::Caption {
            let recording_durations = self.clip_display_durations.clone();
            self.edit_caption_project(
                |project| split_caption_segment(project, index, local, &recording_durations),
                window,
                cx,
            )
        } else {
            self.edit(
                |timeline| edits::split_segment(timeline, kind, index, local),
                window,
                cx,
            )
        };
        if split {
            self.set_selection(None, cx);
            self.note_edit("split", Some(kind));
        }
    }

    // -- Editing: the keyboard -----------------------------------------------

    /// The `Backspace` / `Delete` binding (`TL/index.tsx:963-1006`).
    ///
    /// Every track deletes its selected indices; the clip track alone walks
    /// them in reverse and refuses to empty itself, and the scene track's
    /// action takes one index at a time for the same reason.
    pub(crate) fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popover) = self.transition_popover.take() {
            self.set_clip_transition(popover.index, None, window, cx);
            cx.notify();
            return;
        }
        if !self.range.group.is_empty() {
            self.delete_group(window, cx);
            return;
        }
        let Some(selection) = self.selection.clone() else {
            return;
        };
        let deleted = if selection.track == TrackKind::Caption {
            self.edit_caption_project(
                |project| delete_caption_segments(project, &selection.indices),
                window,
                cx,
            )
        } else {
            self.edit(
                |timeline| edits::delete_segments(timeline, selection.track, &selection.indices),
                window,
                cx,
            )
        };
        if deleted {
            self.set_selection(None, cx);
            self.note_edit("delete", Some(selection.track));
        }
    }

    /// `handleDeleteTrackLane` (`TL/index.tsx:497-555`): the red gutter button
    /// on a text/mask/audio row -- drop the lane's segments, renumber the
    /// lanes above it, and lower the lane count.
    fn delete_track_lane(
        &mut self,
        kind: TrackKind,
        lane: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.track == kind)
        {
            self.set_selection(None, cx);
        }
        let available = self
            .timeline
            .rows
            .iter()
            .filter_map(|row| row.kind.overlay_track(row.lane))
            .collect::<Vec<_>>();
        self.edit_timeline_project(
            |project| edits::delete_track_lane_and_order(project, &available, kind, lane),
            window,
            cx,
        );
        let count = match kind {
            TrackKind::Style => &mut self.tracks.style,
            TrackKind::Image => &mut self.tracks.image,
            TrackKind::Text => &mut self.tracks.text,
            TrackKind::Mask => &mut self.tracks.mask,
            TrackKind::Shape => &mut self.tracks.shape,
            TrackKind::Audio => &mut self.tracks.audio,
            _ => return,
        };
        let current = *count;
        let used = match (kind, self.project.timeline.as_ref()) {
            (TrackKind::Style, Some(timeline)) => edits::used_lane_count(&timeline.style_segments),
            (TrackKind::Image, Some(timeline)) => edits::used_lane_count(&timeline.image_segments),
            (TrackKind::Text, Some(timeline)) => edits::used_lane_count(&timeline.text_segments),
            (TrackKind::Mask, Some(timeline)) => edits::used_lane_count(&timeline.mask_segments),
            (TrackKind::Shape, Some(timeline)) => edits::used_lane_count(&timeline.shape_segments),
            (TrackKind::Audio, Some(timeline)) => edits::used_lane_count(&timeline.audio_segments),
            _ => 0,
        };
        let next = used.max(current.saturating_sub(1));
        match kind {
            TrackKind::Style => self.tracks.style = next,
            TrackKind::Image => self.tracks.image = next,
            TrackKind::Text => self.tracks.text = next,
            TrackKind::Mask => self.tracks.mask = next,
            TrackKind::Shape => self.tracks.shape = next,
            TrackKind::Audio => self.tracks.audio = next,
            _ => {}
        }
        self.hovered_gutter = None;
        self.rebuild_timeline();
        self.note_edit("delete-track", Some(kind));
        cx.notify();
    }

    /// `handleDeleteSingleTrack` (`TL/index.tsx:557-620`): caption and
    /// keyboard clear their segments and switch themselves off.
    fn delete_single_track(
        &mut self,
        kind: TrackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.track == kind)
        {
            self.set_selection(None, cx);
        }
        match kind {
            TrackKind::Caption => {
                if let Some(captions) = self.project.captions.as_mut() {
                    captions.segments.clear();
                    captions.settings.enabled = false;
                }
                if let Some(timeline) = self.project.timeline.as_mut() {
                    timeline.caption_segments.clear();
                    self.project.trimmed_captions.clear();
                }
                self.tracks.caption = false;
            }
            TrackKind::Keyboard => {
                if let Some(keyboard) = self.project.keyboard.as_mut() {
                    keyboard.settings.enabled = false;
                }
                if let Some(timeline) = self.project.timeline.as_mut() {
                    timeline.keyboard_segments.clear();
                }
                self.tracks.keyboard = false;
            }
            _ => return,
        }
        self.hovered_gutter = None;
        self.project_changed(window, cx);
        self.note_edit("delete-track", Some(kind));
    }

    /// `handleClearTrackSegments` (`TL/index.tsx:624-644`): zoom, scene and 3D
    /// keep their row; the button clears every segment on it.
    fn clear_track_segments(
        &mut self,
        kind: TrackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.track == kind)
        {
            self.set_selection(None, cx);
        }
        let cleared = self.edit(
            |timeline| match kind {
                TrackKind::Zoom => {
                    let had = !timeline.zoom_segments.is_empty();
                    timeline.zoom_segments.clear();
                    had
                }
                TrackKind::ThreeD => {
                    let had = !timeline.camera3d_segments.is_empty();
                    timeline.camera3d_segments.clear();
                    had
                }
                TrackKind::Scene => {
                    let had = !timeline.scene_segments.is_empty();
                    timeline.scene_segments.clear();
                    had
                }
                _ => false,
            },
            window,
            cx,
        );
        if cleared {
            self.hovered_gutter = None;
            self.note_edit("clear-track", Some(kind));
        }
    }

    fn split_time(&self) -> f64 {
        if self.playing {
            self.playhead
        } else {
            self.preview_or_playhead()
        }
    }

    fn split_at_playhead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let time = self.split_time();
        if let Some(selection) = self.selection.clone()
            && matches!(selection.track, TrackKind::Style | TrackKind::Image)
            && selection.indices.len() == 1
        {
            let index = selection.indices[0];
            let Some(segment) = self.timeline.segments(selection.track).get(index) else {
                return;
            };
            let local = time - segment.start;
            if self.edit(
                |timeline| edits::split_segment(timeline, selection.track, index, local),
                window,
                cx,
            ) {
                self.note_edit("split", Some(selection.track));
            }
            return;
        }
        // A selected 3D shot under the playhead cuts itself rather than the
        // footage: the shot is what the user is holding.
        if let Some(selection) = self.selection.clone()
            && selection.track == TrackKind::ThreeD
            && selection.indices.len() == 1
            && let Some(segment) = self
                .timeline
                .segments(TrackKind::ThreeD)
                .get(selection.indices[0])
            && time > segment.start
            && time < segment.end
        {
            let index = selection.indices[0];
            let local = time - segment.start;
            if self.edit(
                |timeline| split_camera3d_segment(timeline, index, local),
                window,
                cx,
            ) {
                self.set_selection(None, cx);
                self.note_edit("split", Some(TrackKind::ThreeD));
            }
            return;
        }
        if self.edit(
            |timeline| edits::split_clip_segment(timeline, time, None),
            window,
            cx,
        ) {
            self.set_selection(None, cx);
            self.note_edit("split", Some(TrackKind::Clip));
        }
    }

    /// `Cmd/Ctrl+A` (`TL/index.tsx:1019-1045`).
    fn select_all_on_track(&mut self, cx: &mut Context<Self>) {
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let Some(selection) = self.selection.as_ref() else {
            return;
        };
        let count = edits::segment_count(timeline, selection.track);
        let next = edits::select_all_on_track(Some(selection), count);
        if next.is_some() {
            self.set_selection(next, cx);
            self.note_edit("select-all", self.selection.as_ref().map(|s| s.track));
        }
    }

    /// The scissors toggle -- `S` and the transport button
    /// (`Player.tsx:246-254, 409-427`).
    fn toggle_split_mode(&mut self, cx: &mut Context<Self>) {
        self.split_mode = !self.split_mode;
        if self.split_mode {
            self.markers.mode = false;
            self.range.mode = false;
        }
        if !self.split_mode {
            // `createEffect(() => { if (!split()) setSplitPreview(null) })`
            // (`TL/ClipTrack.tsx:566-568`).
            self.split_preview = None;
        }
        cx.notify();
    }

    /// A frame off the pump. `refresh` as well as `notify`: this window may be
    /// inactive when the first frame lands, and an inactive window repaints
    /// only when explicitly asked (the unit-2 finding).
    ///
    /// The refresh covers **every** frame delivered while inactive, not just
    /// the first: a deactivated editor measured 259 paints against 292
    /// delivered frames, because a plain `notify` on the preview entity leaves
    /// gpui free to coalesce. The engine-side half of the same finding is the
    /// fork's `will_draw` bypass -- a pending next-frame callback used to arm
    /// the inactive-window energy saver and cap fresh frames at 30fps.
    pub fn frame_arrived(
        &mut self,
        frame: EditorFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(instance) = self.instance.as_ref() else {
            self.display_frame(frame, true, window, cx);
            return;
        };
        let may_wait = self.playing
            && self.ordinary_handoff_frame.is_none()
            && self.preparing_candidate_frame.is_none()
            && instance.preparing_adoption().is_none();
        let previous_unpainted = {
            let preview = self.preview.read(cx);
            preview.frame.is_some() && preview.frame_sequence != self.preview_paints.painted.get()
        };
        let frame = (Arc::downgrade(instance), frame);
        let show = self
            .waiting_frame
            .arrive(frame, may_wait, previous_unpainted);
        self.preview_paints
            .waiting
            .set(self.waiting_frame.is_some());
        for (instance, frame) in show.into_iter().flatten() {
            if self.holds_instance(&instance) {
                self.display_frame(frame, true, window, cx);
            }
        }
    }

    fn show_waiting_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_paints.waiting.set(false);
        if let Some((instance, frame)) = self.waiting_frame.take()
            && self.holds_instance(&instance)
        {
            self.display_frame(frame, true, window, cx);
        }
    }

    /// The only place the preview texture is written.
    fn accepted_picture(&mut self, frame: ArrivingFrame) -> Option<EditorPreviewFrame> {
        match frame {
            ArrivingFrame::Ready(picture) => Some(picture),
            #[cfg(not(target_os = "macos"))]
            ArrivingFrame::Rgba(rgba) => {
                let started = Instant::now();
                let streamed = stream_frame(&self.preview_stream, rgba);
                if let Some(stats) = &self.stats {
                    stats
                        .convert_nanos
                        .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    stats.convert_samples.fetch_add(1, Ordering::Relaxed);
                }
                streamed.then(|| EditorPreviewFrame::Stream(self.preview_stream.clone()))
            }
        }
    }

    fn display_frame(
        &mut self,
        frame: EditorFrame,
        ordinary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let adoption = ordinary
            .then(|| {
                self.instance
                    .as_ref()
                    .and_then(|instance| instance.preparing_adoption())
            })
            .flatten()
            .filter(|adoption| !adoption.is_owner());
        if let Some(adoption) = &adoption {
            if adoption.invalidated() {
                self.retry_preparing_candidate(window, cx);
                return;
            }
            let Some(snapshot) = adoption.snapshot() else {
                return;
            };
            let current =
                (snapshot.playback.playhead_seconds * f64::from(EDITOR_PREVIEW_FPS)).floor() as u32;
            if frame.number < current.saturating_sub(2) || frame.number > current.saturating_add(1)
            {
                return;
            }
            self.preparing_candidate_frame = Some(frame.number);
        }
        let candidate_number = frame.number;
        if self
            .ordinary_handoff_frame
            .is_some_and(|target| frame.number != target)
        {
            return;
        }
        let Some(picture) = self.accepted_picture(frame.frame) else {
            return;
        };
        let handoff_target = self.transport.as_ref().and(self.ordinary_handoff_frame);
        let first_frame = self.latest_frame.is_none();
        let overlay_live = self.player_panel_hovered || self.canvas_drag.is_some();
        let layout_changed = self
            .frame_layout
            .map(|layout| canvas_hit_layout(layout, overlay_live))
            != Some(canvas_hit_layout(frame.layout, overlay_live));
        if self.frame_layout.map(|layout| layout.output_size) != Some(frame.layout.output_size) {
            tracing::info!(
                output_size = ?frame.layout.output_size,
                display = ?frame.layout.display,
                camera = ?frame.layout.camera,
                active = window.is_window_active(),
                "editor frame size"
            );
        }
        tracing::debug!(number = frame.number, "editor frame");
        self.frame_layout = Some(frame.layout);
        // `createEffect(on(latestFrameLayout, () => { if (!dragging)
        // setDragRects(null) }))` (`CanvasElementsOverlay.tsx:214-222`): the
        // optimistic rect is dropped the moment the renderer agrees with it.
        let cleared_drag_rect = self.canvas_drag.is_none()
            && (self.canvas_drag_rect.take().is_some()
                || self.canvas_drag_camera_rect.take().is_some());
        let frame_size = (
            frame.layout.output_size[0] as f32,
            frame.layout.output_size[1] as f32,
        );
        self.latest_frame = Some(picture.clone());
        let previous = self.preview.update(cx, |preview, cx| {
            preview.set_frame(picture, frame.number, frame_size, self.stats.clone(), cx)
        });
        if let Some(EditorPreviewFrame::Image(previous)) = previous {
            let _ = window.drop_image(previous);
        }
        if let Some(stats) = &self.stats {
            stats.presented.fetch_add(1, Ordering::Relaxed);
        }
        let interactive = self.preview_resolution();
        if !self.playing
            && frame_size.0 <= interactive.x as f32
            && frame_size.1 <= interactive.y as f32
        {
            // Frames the engine finished after a pause are still playback, not
            // a scrub: nothing is moving, so redraw them without the idle wait.
            let playback_tail = self
                .paused_requests
                .as_ref()
                .is_some_and(|requests| !requests.has_changed().unwrap_or(true));
            let delay = if playback_tail {
                Duration::ZERO
            } else {
                SHARP_PREVIEW_IDLE
            };
            self.schedule_sharp_preview(delay, cx);
        }
        if frame_layout_requires_editor_invalidation(
            first_frame,
            self.playing,
            layout_changed,
            cleared_drag_rect,
        ) {
            cx.notify();
        }
        // `refresh()` is a whole-window invalidation, so calling it per frame on
        // an inactive window rebuilds the sidebar, timeline and panels at 60Hz:
        // measured, that saturates the main thread and the pump drops 224 of 298
        // frames. The preview entity's own `notify` already marks the frame
        // dirty, and the fork's `will_draw` bypass is what lets a dirty frame
        // through the inactive-window throttle -- so the cheap half is enough
        // and this stays scoped to the first frame and the paused re-render.
        if !window.is_window_active() && (first_frame || !self.playing) {
            window.refresh();
        }
        if let Some(adoption) = adoption {
            cx.on_next_frame(window, move |this, window, cx| {
                if this.preparing_candidate_frame != Some(candidate_number) {
                    return;
                }
                this.preparing_candidate_frame = None;
                if adoption.try_commit(candidate_number, EDITOR_PREVIEW_FPS) {
                    this.preparing_presentation = None;
                    this.preparing_seed = None;
                    this.ordinary_handoff_frame = None;
                    drop(this.preparing_consumer.take());
                    this.paused_handoff_done(cx);
                } else {
                    this.retry_preparing_candidate(window, cx);
                }
                cx.notify();
                window.refresh();
            });
            window.refresh();
        } else if let Some(target) = handoff_target {
            cx.on_next_frame(window, move |this, window, cx| {
                this.finish_ordinary_handoff(target, window, cx);
            });
            window.refresh();
        }
    }

    fn sync_appearance(&mut self, window: &Window, cx: &gpui::App) {
        self.theme.refresh(window, cx, false);
    }

    fn auto_zoom_prompt(&self) -> &'static str {
        self.auto_zoom_message
            .unwrap_or(tr::editor::window::zoom_lane::prompt)()
    }

    /// Track, clip and segment placeholder names live in the timeline model,
    /// so a language change rebuilds it.
    fn sync_locale(&mut self) {
        let locale = crate::i18n::current();
        if self.timeline_locale != locale {
            self.timeline_locale = locale;
            if self.project_ready() {
                self.rebuild_timeline();
            }
        }
    }

    /// `NameEditor`'s commit (`Header.tsx:303-318`), verbatim.
    ///
    /// Return and Escape both call `blur()` there, and it is `onBlur` that
    /// does the work -- so **Escape commits rather than reverts** in the
    /// shipping app, and it does here too. The guard is the same: a trimmed
    /// name shorter than 5 or longer than 100 characters is rejected and the
    /// field snaps back to the stored one.
    fn on_name_event(
        &mut self,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, ui::TextInputEvent::Changed) {
            return;
        }
        if let Err(error) = self.commit_pretty_name(cx) {
            tracing::error!(%error, "recording title was not saved");
            cx.spawn(async move |_, _| {
                crate::platform::alert_dialog(
                    tr::editor::window::title::not_saved(),
                    &tr::editor::window::title::not_saved_message(error),
                );
            })
            .detach();
            return;
        }
        if matches!(
            event,
            ui::TextInputEvent::Confirmed | ui::TextInputEvent::Cancelled
        ) {
            let focus = self.focus.clone();
            window.focus(&focus, cx);
        }
    }

    fn commit_pretty_name(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if !self.project_ready() {
            return Ok(());
        }
        let Some(stored) = self.summary().map(|summary| summary.pretty_name.clone()) else {
            return Ok(());
        };
        let draft = self.name_input.read(cx).text().trim().to_string();
        let count = draft.chars().count();
        if !(5..=100).contains(&count) || draft == stored {
            if draft != stored {
                self.name_input
                    .update(cx, |input, cx| input.set_text(stored, cx));
                cx.notify();
            }
            return Ok(());
        }

        // `set_pretty_name` (`apps/desktop/src-tauri/src/lib.rs:3175-3179`):
        // load the meta, replace one field, save it back. It is
        // `recording-meta.json`, not `project-config.json`, so it goes nowhere
        // near the debounced project write or the undo history -- the Tauri
        // history is `createStoreHistory` over the *project* store alone
        // (`ED/context.ts:1920-1930`), so a rename is not undoable there either.
        let path = self.project_path.clone();
        let mut meta = RecordingMeta::load_for_project(&path)
            .map_err(|error| tr::editor::window::title::read_failed(path.display(), error))?;
        meta.pretty_name = draft.clone();
        meta.save_for_project()
            .map_err(|error| tr::editor::window::title::save_failed(path.display(), error))?;
        if let LoadState::Ready(summary) = &mut self.state {
            summary.pretty_name = draft.clone();
        }
        self.name_input
            .update(cx, |input, cx| input.set_text(draft.clone(), cx));
        tracing::info!(name = %draft, "renamed project");
        // The main window, Settings and the tray list recordings by name, and
        // closing the editor refreshes them only when the thumbnail changed.
        if !crate::library::release_fresh_blank(&path, cx) {
            cx.defer(crate::app_windows::refresh_library_after_delete);
        }
        cx.notify();
        Ok(())
    }

    pub(crate) fn hex_input(
        &self,
        target: crate::editor_sidebar::ColorTarget,
    ) -> Option<&Entity<ui::TextInputState>> {
        self.hex_inputs.get(&target)
    }

    /// Create a hex field the first time a frame draws it, and subscribe to it.
    /// The three-line dance is the same one `new` does for the four the
    /// background tab always has.
    pub(crate) fn ensure_hex_input(
        &mut self,
        target: crate::editor_sidebar::ColorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hex_inputs.contains_key(&target) {
            return;
        }
        let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        self.push_text_subscription(cx.subscribe_in(
            &input,
            window,
            move |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                this.on_hex_event(target, event, window, cx)
            },
        ));
        self.hex_inputs.insert(target, input);
    }

    /// `createWritableMemo(() => rgbToHex(props.value))`: each hex field
    /// re-derives from the colour whenever the colour moves under it -- the
    /// `NSColorPanel`, a preset swatch, an undo -- but never while it has
    /// focus, or it would fight what is being typed.
    ///
    /// It runs from `render` rather than from `render_rgb_input` because the
    /// focus test needs a `&Window` and the sidebar's render chain is threaded
    /// with `&self` alone.
    pub(crate) fn sync_hex_inputs(&mut self, window: &Window, cx: &mut Context<Self>) {
        for (target, input) in self.hex_inputs.clone() {
            let Some(value) = self.color_for(target) else {
                continue;
            };
            if input.read(cx).focus_handle().is_focused(window) {
                continue;
            }
            let hex = crate::editor_sidebar::rgb_to_hex(value);
            if input.read(cx).text() != hex {
                input.update(cx, |input, cx| input.set_text(hex, cx));
            }
        }
    }

    /// `RgbInput`'s three handlers (`color-utils.tsx:27-96`).
    ///
    /// * `onInput` commits live, but only once the text holds a complete
    ///   6- or 8-digit colour -- which is what stops `#4` from being read as
    ///   `#440044` halfway through a paste.
    /// * `onKeyDown` Enter and `onBlur` both commit, and both revert the text
    ///   to the value in force when the field was entered if it does not parse.
    fn on_hex_event(
        &mut self,
        target: crate::editor_sidebar::ColorTarget,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ui::TextInputEvent::Changed => {
                let Some(input) = self.hex_input(target) else {
                    return;
                };
                let text = input.read(cx).text().to_string();
                let digits = crate::editor_sidebar::hex_digit_count(&text);
                if digits != 6 && digits != 8 {
                    return;
                }
                let Some(rgba) = crate::editor_sidebar::hex_to_rgb(text.trim()) else {
                    return;
                };
                let rgb = hex_to_color(rgba);
                if self.color_for(target) != Some(rgb) {
                    self.set_color(target, rgb, window, cx);
                }
            }
            ui::TextInputEvent::Confirmed | ui::TextInputEvent::Cancelled => {
                self.commit_hex(target, window, cx);
                let focus = self.focus.clone();
                window.focus(&focus, cx);
            }
            ui::TextInputEvent::Blurred => self.commit_hex(target, window, cx),
        }
    }

    /// The popover's own hex field -- the same three handlers as
    /// [`Self::on_hex_event`], but a commit also re-seats the picker's HSV so
    /// the field and hue thumb jump to the typed colour.
    fn on_picker_hex_event(
        &mut self,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ui::TextInputEvent::Changed => {
                let text = self.picker_hex.read(cx).text().to_string();
                let digits = crate::editor_sidebar::hex_digit_count(&text);
                if digits != 6 && digits != 8 {
                    return;
                }
                if let Some(rgba) = crate::editor_sidebar::hex_to_rgb(text.trim()) {
                    self.apply_picker_rgb([rgba[0], rgba[1], rgba[2]], window, cx);
                }
            }
            ui::TextInputEvent::Confirmed | ui::TextInputEvent::Cancelled => {
                self.commit_picker_hex(window, cx);
                let focus = self.focus.clone();
                window.focus(&focus, cx);
            }
            ui::TextInputEvent::Blurred => self.commit_picker_hex(window, cx),
        }
    }

    fn commit_picker_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.picker_hex.read(cx).text().trim().to_string();
        match crate::editor_sidebar::hex_to_rgb(&text) {
            Some(rgba) => {
                self.apply_picker_rgb([rgba[0], rgba[1], rgba[2]], window, cx);
                let rgb = crate::editor_sidebar::rgb_to_hex([
                    u16::from(rgba[0]),
                    u16::from(rgba[1]),
                    u16::from(rgba[2]),
                ]);
                self.picker_hex
                    .update(cx, |input, cx| input.set_text(rgb, cx));
            }
            None => {
                let current = self
                    .sidebar
                    .color_picker
                    .map(|picker| {
                        let rgb = picker.rgb();
                        crate::editor_sidebar::rgb_to_hex([
                            u16::from(rgb[0]),
                            u16::from(rgb[1]),
                            u16::from(rgb[2]),
                        ])
                    })
                    .unwrap_or_default();
                self.picker_hex
                    .update(cx, |input, cx| input.set_text(current, cx));
            }
        }
        cx.notify();
    }

    fn apply_picker_rgb(&mut self, rgb: [u8; 3], window: &mut Window, cx: &mut Context<Self>) {
        let (hue, sat, val) = ui::rgb_to_hsv(rgb);
        self.apply_picker_color(hue, sat, val, window, cx);
    }

    fn commit_hex(
        &mut self,
        target: crate::editor_sidebar::ColorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.hex_input(target).cloned() else {
            return;
        };
        let text = input.read(cx).text().trim().to_string();
        match crate::editor_sidebar::hex_to_rgb(&text) {
            Some(rgba) => {
                let rgb = hex_to_color(rgba);
                // `props.onChange(props.value)` on an invalid blur re-fires with
                // the value already in force; pushing a history step for a
                // no-op would cost the user an extra Cmd-Z for nothing.
                if self.color_for(target) != Some(rgb) {
                    self.set_color(target, rgb, window, cx);
                }
                input.update(cx, |input, cx| {
                    input.set_text(crate::editor_sidebar::rgb_to_hex(rgb), cx)
                });
            }
            // `if (!commitValue(..)) { setText(prevHex); props.onChange(props.value) }`
            None => {
                let current = self
                    .color_for(target)
                    .map(crate::editor_sidebar::rgb_to_hex)
                    .unwrap_or_default();
                input.update(cx, |input, cx| input.set_text(current, cx));
            }
        }
        cx.notify();
    }

    pub(crate) fn summary(&self) -> Option<&ProjectSummary> {
        match &self.state {
            LoadState::Ready(summary) => Some(summary),
            _ => None,
        }
    }

    /// `bg-gray-1 dark:bg-gray-2` -- the card/sidebar/panel surface. The
    /// editor takes the plain Radix values, not the material remaps: it is not
    /// a chrome route, so none of the `--macos-settings-*` overrides apply.
    pub(crate) fn panel_bg(&self) -> Hsla {
        self.theme.editor.card.into()
    }

    /// The root's window surface (`--ed-window`).
    fn root_bg(&self) -> Hsla {
        self.theme.editor.window.into()
    }

    /// The hairline every editor card is ringed with (`--ed-line`).
    pub(crate) fn card_line(&self) -> Hsla {
        self.theme.editor.line.into()
    }

    // -- Header --------------------------------------------------------------

    /// The header's undo and redo buttons (`Header.tsx:145-168`).
    ///
    /// Two quirks, both transcribed: the click **clears the timeline selection
    /// first** and only then walks the history, and the disabled predicate is
    /// `!canUndo() && !selection` -- so a button with nothing to undo is still
    /// enabled while something is selected, and pressing it just deselects.
    fn history_button(
        &self,
        id: &'static str,
        icon: &'static str,
        undo: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let can = if undo {
            self.history.can_undo()
        } else {
            self.history.can_redo()
        };
        let enabled = self.project_ready() && (can || self.selection.is_some());
        ui::EditorButton::plain(&theme, id)
            .left_icon(icon)
            .disabled(!enabled)
            .tooltip(
                &theme,
                if undo {
                    tr::editor::window::undo()
                } else {
                    tr::editor::window::redo()
                },
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if !(this.history.can_undo() || this.history.can_redo() || this.selection.is_some())
                {
                    return;
                }
                let had_selection = this.selection.is_some();
                if had_selection {
                    this.set_selection(None, cx);
                }
                if undo {
                    this.undo(window, cx);
                } else {
                    this.redo(window, cx);
                }
                window.refresh();
            }))
    }

    fn aspect_ratio_label(aspect: Option<&cap_project::AspectRatio>) -> &'static str {
        match aspect {
            None => tr::editor::window::aspect::auto(),
            Some(cap_project::AspectRatio::Wide) => tr::editor::window::aspect::wide(),
            Some(cap_project::AspectRatio::Vertical) => tr::editor::window::aspect::vertical(),
            Some(cap_project::AspectRatio::Square) => tr::editor::window::aspect::square(),
            Some(cap_project::AspectRatio::Classic) => tr::editor::window::aspect::classic(),
            Some(cap_project::AspectRatio::Tall) => tr::editor::window::aspect::tall(),
            Some(cap_project::AspectRatio::FiveByFour) => "5:4",
            Some(cap_project::AspectRatio::ThreeByTwo) => "3:2",
            Some(cap_project::AspectRatio::FourByFive) => "4:5",
        }
    }

    fn toolbar_menu_items(&self, kind: ToolbarMenu) -> Vec<ui::MenuItem> {
        match kind {
            ToolbarMenu::AspectRatio => {
                type Label = fn() -> &'static str;
                const OPTIONS: &[(Option<cap_project::AspectRatio>, Label)] = &[
                    (None, tr::editor::window::aspect::auto),
                    (
                        Some(cap_project::AspectRatio::Wide),
                        tr::editor::window::aspect::wide_ratio,
                    ),
                    (
                        Some(cap_project::AspectRatio::Vertical),
                        tr::editor::window::aspect::vertical_ratio,
                    ),
                    (
                        Some(cap_project::AspectRatio::Square),
                        tr::editor::window::aspect::square_ratio,
                    ),
                    (
                        Some(cap_project::AspectRatio::Classic),
                        tr::editor::window::aspect::classic_ratio,
                    ),
                    (
                        Some(cap_project::AspectRatio::Tall),
                        tr::editor::window::aspect::tall_ratio,
                    ),
                ];
                OPTIONS
                    .iter()
                    .map(|(value, label)| {
                        ui::MenuItem::new(
                            label(),
                            aspect_ratio_eq(value, &self.project.aspect_ratio),
                        )
                    })
                    .collect()
            }
            ToolbarMenu::PreviewSpeed => cap_editor::PreviewSpeed::ALL
                .iter()
                .map(|speed| ui::MenuItem::new(speed.label(), *speed == self.preview_speed))
                .collect(),
            ToolbarMenu::CaptionDownload => crate::caption_export::CaptionFormat::ALL
                .iter()
                .map(|format| ui::MenuItem::new(format.label(), false))
                .collect(),
            ToolbarMenu::AddClips => vec![
                ui::MenuItem::new(tr::editor::clips::import_existing(), false),
                ui::MenuItem::new(tr::editor::clips::import_mp4(), false),
            ],
            ToolbarMenu::FrameImage => self.frame_image_menu_items(),
        }
    }

    pub(crate) fn caption_download_menu_open(&self) -> bool {
        self.toolbar_menu
            .as_ref()
            .is_some_and(|menu| menu.kind == ToolbarMenu::CaptionDownload)
    }

    pub(crate) fn open_caption_download_menu(
        &mut self,
        trigger_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_toolbar_menu(ToolbarMenu::CaptionDownload, trigger_bounds, window, cx);
    }

    pub(crate) fn download_captions(
        &mut self,
        format: crate::caption_export::CaptionFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cues = crate::caption_export::cues(&self.project);
        if cues.is_empty() {
            return;
        }
        let contents = crate::caption_export::format(&cues, format);
        let extension = format.extension();
        let pretty_name = self
            .summary()
            .map(|summary| summary.pretty_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Cap Recording".into());
        let name = crate::editor_export::export_file_name(&pretty_name, extension);
        tracing::info!(format = extension, cues = cues.len(), "caption download");
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = crate::platform::save_file_panel_async(&name, &[extension], cx).await
            else {
                return;
            };
            let written = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { std::fs::write(&path, contents) }
                })
                .await;
            this.update_in(cx, |this, window, cx| match written {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "captions saved");
                    this.show_notice(tr::editor::transcript::captions_saved(), window, cx);
                }
                Err(error) => {
                    tracing::error!(%error, "saving captions failed");
                    this.show_notice(
                        tr::editor::transcript::captions_save_failed(error.to_string()),
                        window,
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_toolbar_menu(
        &mut self,
        kind: ToolbarMenu,
        trigger_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        self.add_track = None;
        let items = self.toolbar_menu_items(kind);
        self.toolbar_menu = Some(OpenToolbarMenu {
            kind,
            state: ui::MenuState::anchored(trigger_bounds, &items),
        });
        cx.notify();
    }

    fn toolbar_menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.toolbar_menu.as_mut() else {
            return false;
        };
        let kind = menu.kind;
        match menu.state.on_key(key) {
            ui::MenuKey::Moved => {
                cx.notify();
                true
            }
            ui::MenuKey::Commit(index) => {
                self.choose_toolbar_menu(kind, index, window, cx);
                true
            }
            ui::MenuKey::Dismiss => {
                self.toolbar_menu = None;
                cx.notify();
                true
            }
            ui::MenuKey::Ignored => false,
        }
    }

    fn choose_toolbar_menu(
        &mut self,
        kind: ToolbarMenu,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toolbar_menu = None;
        match kind {
            ToolbarMenu::AspectRatio => {
                const OPTIONS: [Option<cap_project::AspectRatio>; 6] = [
                    None,
                    Some(cap_project::AspectRatio::Wide),
                    Some(cap_project::AspectRatio::Vertical),
                    Some(cap_project::AspectRatio::Square),
                    Some(cap_project::AspectRatio::Classic),
                    Some(cap_project::AspectRatio::Tall),
                ];
                let Some(next) = OPTIONS.get(index).cloned() else {
                    return;
                };
                self.edit_project("aspect-ratio", window, cx, move |project| {
                    if aspect_ratio_eq(&project.aspect_ratio, &next) {
                        return false;
                    }
                    project.aspect_ratio = next;
                    true
                });
            }
            ToolbarMenu::PreviewSpeed => {
                if let Some(speed) = cap_editor::PreviewSpeed::ALL.get(index) {
                    self.set_preview_speed(*speed, window, cx);
                }
            }
            ToolbarMenu::CaptionDownload => {
                if let Some(format) = crate::caption_export::CaptionFormat::ALL.get(index) {
                    self.download_captions(*format, window, cx);
                }
            }
            ToolbarMenu::AddClips => match index {
                0 => self.pick_existing_recording(window, cx),
                1 => self.pick_mp4(window, cx),
                _ => {}
            },
            ToolbarMenu::FrameImage => self.choose_frame_image_item(index, window, cx),
        }
        cx.notify();
        window.refresh();
    }

    fn render_toolbar_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.toolbar_menu.as_ref()?;
        let kind = menu.kind;
        let items = self.toolbar_menu_items(kind);
        Some(
            ui::Menu::editor(&self.theme, "toolbar-menu", items, &menu.state)
                .min_width(match kind {
                    ToolbarMenu::AspectRatio => px(200.),
                    ToolbarMenu::PreviewSpeed => px(96.),
                    ToolbarMenu::CaptionDownload => px(160.),
                    ToolbarMenu::AddClips => px(180.),
                    ToolbarMenu::FrameImage => px(220.),
                })
                .on_select(cx.listener(move |this, index: &usize, window, cx| {
                    this.choose_toolbar_menu(kind, *index, window, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _window, cx| {
                    this.toolbar_menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// Preview only: the playback engine and the audio callback read the
    /// shared speed on their next frame, so a running playback changes pace
    /// in place without a restart, and export never sees it.
    fn set_preview_speed(
        &mut self,
        speed: cap_editor::PreviewSpeed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if speed == self.preview_speed {
            return;
        }
        self.preview_speed = speed;
        if let Some(instance) = &self.instance {
            instance.set_preview_speed(speed);
        }
        tracing::info!(speed = speed.as_f64(), "preview speed");
        if !crate::store::set_store_setting(
            crate::store::GENERAL_SETTINGS,
            crate::store::EDITOR_PREVIEW_SPEED_KEY,
            serde_json::json!(speed.as_f64()),
        ) {
            tracing::warn!("failed to persist preview speed");
        }
        self.invalidate_playback_chrome(window, cx);
        cx.notify();
    }

    fn toggle_preview_enhance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_enhance(!self.preview_enhance, window, cx);
    }

    /// Enhance is one setting: the export and the paused preview follow it
    /// together, from the toolbar or the export page.
    pub(crate) fn set_enhance(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_enhance = on;
        self.update_enhance_card(cx);
        if !crate::store::set_store_setting(
            crate::store::GENERAL_SETTINGS,
            crate::store::EDITOR_PREVIEW_ENHANCE_KEY,
            serde_json::json!(on),
        ) {
            tracing::warn!("failed to persist the enhance toggle");
        }
        match self.export.as_mut() {
            Some(export) => export.set_enhance_quality(on),
            None => crate::editor_export::ExportUi::save_enhance_quality(on),
        }
        self.publish_project();
        cx.notify();
        window.refresh();
    }

    fn has_open_menu(&self) -> bool {
        self.sidebar.menu.is_some()
            || self.toolbar_menu.is_some()
            || self.text_menu.is_some()
            || self.range.menu.is_some()
            || self.add_track.is_some()
            || self.clip_speed.is_some()
            || self.sidebar.color_picker.is_some()
            || self.presets_menu.is_some()
            || self.preset_dialog.is_some()
            || self.clips.has_open_menu()
            || self.audio_picker.is_some()
            || self.camera3d_picker
            || self.frame_controls.is_open()
    }

    fn step_preview_speed(&mut self, faster: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = if faster {
            self.preview_speed.faster()
        } else {
            self.preview_speed.slower()
        };
        if let Some(next) = next {
            self.set_preview_speed(next, window, cx);
        }
    }

    fn set_preview_quality(
        &mut self,
        quality: crate::store::EditorPreviewQuality,
        cx: &mut Context<Self>,
    ) {
        if !crate::store::set_editor_preview_quality(quality) {
            tracing::warn!("failed to persist preview quality");
        }
        if quality == self.preview_quality {
            return;
        }
        let was_playing = self.playing;
        let from = self.playhead;
        self.preview_quality = quality;
        let resolution = self.preview_resolution();
        if let Some(transport) = &self.transport {
            transport.set_resolution(resolution);
        }
        if was_playing {
            self.stop_playback(cx);
            self.start_playback(from, cx);
        } else {
            self.publish_project();
        }
        cx.notify();
    }

    fn open_recording_bundle(&mut self, cx: &mut Context<Self>) {
        self.set_selection(None, cx);
        crate::library::release_fresh_blank(&self.project_path, cx);
        crate::library::reveal_path(&self.project_path, cx);
    }

    fn delete_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_selection(None, cx);
        let path = self.project_path.clone();
        let handle = window.window_handle().downcast::<Self>();
        if let Some(handle) = handle {
            cx.defer(move |cx| crate::app_windows::request_editor_deletion(path, handle, cx));
        }
    }

    /// Ctrl+W ([`crate::linux_close_key`]): the checks the window's close runs
    /// (`on_window_should_close` in [`Self::new`]), then the close itself,
    /// which Wayland gives an app no way to request of its own window.
    #[cfg(target_os = "linux")]
    pub(crate) fn close_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let blocked = match self.busy_reason() {
            Some(reason) => Some(reason.to_string()),
            None => self.flush_pending_saves(cx).err(),
        };
        if let Some(message) = blocked {
            if self.export.as_ref().is_some_and(|export| {
                export.phase == crate::editor_export::ExportPhase::ChoosingFile
            }) {
                let response = crate::editor_modal::retained_alert(&message, window, cx);
                cx.spawn(async move |_, _| response.await).detach();
                return;
            }
            cx.spawn(async move |_, _| {
                crate::platform::alert_dialog(tr::editor::modal::recording_retained(), &message);
            })
            .detach();
            return;
        }
        let path = self.project_path.clone();
        let window_id = window.window_handle().window_id();
        crate::transcription::cancel_refinement(&path);
        window.remove_window();
        cx.defer(move |cx| crate::app_windows::editor_closed(&path, window_id, cx));
    }

    pub(crate) fn busy_reason(&self) -> Option<&'static str> {
        if self
            .export
            .as_ref()
            .is_some_and(|export| export.phase.is_busy())
        {
            Some(tr::editor::window::busy::export())
        } else if self.clips.is_importing() {
            Some(tr::editor::window::busy::clip_import())
        } else {
            self.voiceover_busy_reason()
        }
    }

    pub(crate) fn deletion_blocked_reason(&self) -> Option<&'static str> {
        self.busy_reason().or((self.instance.is_none()
            && !matches!(self.state, LoadState::Failed(_)))
        .then(tr::editor::window::busy::opening))
    }

    pub(crate) fn prepare_for_deletion(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Option<Arc<EditorInstance>>, String> {
        if let Some(reason) = self.deletion_blocked_reason() {
            return Err(reason.into());
        }
        self.pending_save
            .borrow_mut()
            .try_flush()
            .map_err(tr::editor::window::busy::save_before_delete_failed)?;
        self.save_task = None;
        self.stop_playback(cx);
        self.export = None;
        Ok(self.take_instance())
    }

    pub(crate) fn open_add_track(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_track.is_some() {
            self.add_track = None;
            cx.notify();
            return;
        }
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        self.toolbar_menu = None;
        let viewport = window.viewport_size();
        // The header strip is the first thing inside the timeline card, whose
        // geometry is fixed from the window's bottom edge, so the ruler's
        // baseline is a constant offset from the bottom-left corner.
        let timeline_height = self
            .clamp_timeline_height(self.preferred_timeline_height(), f32::from(viewport.height));
        let header_bottom = f32::from(viewport.height) - timeline_height
            + TIMELINE_CARD_BORDER
            + TIMELINE_TOP_PADDING
            + TIMELINE_HEADER_HEIGHT;
        self.add_track_opens += 1;
        self.add_track = Some(AddTrackMenu {
            left: px(TIMELINE_SLOT_PADDING
                + TIMELINE_CARD_BORDER
                + TIMELINE_PADDING
                + TRACK_GUTTER),
            bottom: px(f32::from(viewport.height) - header_bottom),
            generation: self.add_track_opens,
            hovered: None,
        });
        cx.notify();
    }

    fn open_presets_menu(
        &mut self,
        anchor: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_ready() {
            return;
        }
        if self.presets_menu.is_some() {
            self.presets_menu = None;
            cx.notify();
            return;
        }
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        self.toolbar_menu = None;
        let viewport = window.viewport_size();
        // `gutter={8}`, opening downward from the header trigger; `w-72`.
        let x = f32::from(anchor.x)
            .min(f32::from(viewport.width) - PRESETS_MENU_WIDTH - 12.)
            .max(12.);
        let y = f32::from(anchor.y) + 8.;
        self.ensure_look_wallpapers(window, cx);
        self.presets_menu = Some(PresetsMenu {
            origin: point(px(x), px(y)),
            store: crate::presets::PresetsStore::load(),
            submenu: None,
            scroll: gpui::ScrollHandle::new(),
            current_look: crate::looks::current_look(&self.project),
        });
        cx.notify();
    }

    /// A built-in look: its styling over the project, one undo entry.
    fn apply_look_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(look) = crate::looks::LOOKS.get(index) else {
            return;
        };
        self.end_look_preview(cx);
        let next = crate::looks::apply_look(look, &self.project);
        tracing::info!(look = look.id, "look applied");
        self.apply_project_preset(next, window, cx);
    }

    /// Shows look `index` on the video while its card is hovered, without
    /// saving it or adding an undo step.
    fn preview_look(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(look) = crate::looks::LOOKS.get(index) else {
            return;
        };
        if self
            .look_preview
            .as_ref()
            .is_some_and(|(shown, _)| *shown == index)
        {
            return;
        }
        let saved = match self.look_preview.take() {
            Some((_, saved)) => saved,
            None => self.project.clone(),
        };
        self.project = crate::looks::apply_look(look, &saved);
        self.look_preview = Some((index, saved));
        self.publish_project();
        cx.notify();
    }

    /// An edit that reached the project while a look was previewed (a
    /// shortcut, say) landed on the previewed project: keep the edit, take
    /// the look off, and end the preview so nothing restores over it.
    /// Returns whether a preview was ended.
    fn keep_edit_under_look_preview(&mut self) -> bool {
        crate::looks::keep_edit_under_preview(&mut self.project, &mut self.look_preview)
    }

    /// Puts the project back as it was before a look was previewed.
    pub(crate) fn end_look_preview(&mut self, cx: &mut Context<Self>) {
        let Some((_, saved)) = self.look_preview.take() else {
            return;
        };
        self.project = saved;
        self.publish_project();
        cx.notify();
    }

    /// The looks gallery atop the presets menu: four across, each a small
    /// picture of the look, its name, and its one line on hover.
    fn render_looks_gallery(&self, menu: &PresetsMenu, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let editor = theme.editor;
        let current = menu.current_look;
        let cards: Vec<gpui::AnyElement> = crate::looks::LOOKS
            .iter()
            .enumerate()
            .map(|(index, look)| {
                let selected = current == Some(look.id);
                let image = match look.background {
                    crate::looks::LookBackground::Wallpaper(id) => self.wallpaper_thumbnail(id),
                    _ => None,
                };
                div()
                    .id(SharedString::from(format!("look-{}", look.id)))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .p(px(4.))
                    .rounded(px(12.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(Hsla::from(editor.ctl)))
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        if *hovered {
                            this.preview_look(index, cx);
                        } else if this
                            .look_preview
                            .as_ref()
                            .is_some_and(|(shown, _)| *shown == index)
                        {
                            this.end_look_preview(cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_look_at(index, window, cx);
                    }))
                    .child(look_preview(&theme, look, image, selected))
                    .child(
                        div()
                            .px(px(2.))
                            .text_size(px(12.5))
                            .line_height(px(15.))
                            .text_color(Hsla::from(if selected {
                                editor.text_1
                            } else {
                                editor.text_2
                            }))
                            .truncate()
                            .child((look.name)()),
                    )
                    .into_any_element()
            })
            .collect();
        let mut rows = Vec::new();
        let mut cards = cards.into_iter();
        loop {
            let row: Vec<_> = cards.by_ref().take(4).collect();
            if row.is_empty() {
                break;
            }
            rows.push(div().flex().flex_row().gap(px(4.)).children(row));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(8.))
            .pt(px(10.))
            .pb(px(8.))
            .border_b_1()
            .border_color(Hsla::from(editor.line))
            .child(
                div()
                    .px(px(6.))
                    .pb(px(4.))
                    .text_size(px(12.))
                    .text_color(Hsla::from(editor.text_2))
                    .child(tr::editor::window::looks::title()),
            )
            .children(rows)
            .child(self.render_look_details(current))
            .into_any_element()
    }

    /// Under the gallery: the hovered look (or the one the project wears),
    /// what it is for, and every setting it changes, so a look's effect is
    /// clear before it is applied. The video behind shows it live.
    fn render_look_details(&self, current: Option<&'static str>) -> gpui::AnyElement {
        let theme = self.theme;
        let editor = theme.editor;
        let look = self
            .look_preview
            .as_ref()
            .and_then(|(index, _)| crate::looks::LOOKS.get(*index))
            .or_else(|| {
                current.and_then(|id| crate::looks::LOOKS.iter().find(|look| look.id == id))
            });
        let body = div()
            .mx(px(4.))
            .mt(px(4.))
            .p(px(10.))
            .rounded(px(10.))
            .bg(Hsla::from(editor.ctl))
            .shadow(editor.trough_ring())
            .flex()
            .flex_col()
            .gap(px(6.));
        let Some(look) = look else {
            return body
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(Hsla::from(editor.text_2))
                        .child(tr::editor::window::looks::preview_hint()),
                )
                .into_any_element();
        };
        let chip = |icon: &'static str, label: String| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .h(px(22.))
                .px(px(8.))
                .rounded(px(7.))
                .bg(Hsla::from(editor.ctl_active))
                .text_size(px(11.5))
                .text_color(Hsla::from(editor.text_1))
                .child(
                    svg()
                        .path(icon)
                        .size(px(12.))
                        .text_color(Hsla::from(editor.text_2)),
                )
                .child(label)
        };
        body.child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(Hsla::from(editor.text_1))
                        .child((look.name)()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(Hsla::from(editor.text_2))
                        .child((look.description)()),
                ),
        )
        .child(
            div().flex().flex_row().flex_wrap().gap(px(5.)).children(
                look_changes(look)
                    .into_iter()
                    .map(|(icon, label)| chip(icon, label)),
            ),
        )
        .into_any_element()
    }

    /// Apply row `index`: the preset's config with the current timeline and
    /// clips kept -- one undo entry, like any other config edit.
    fn apply_preset_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.end_look_preview(cx);
        let Some(menu) = self.presets_menu.as_ref() else {
            return;
        };
        let Some(entry) = menu.store.presets.get(index) else {
            return;
        };
        let Some(next) = crate::presets::apply_preset(&entry.config, &self.project) else {
            tracing::warn!("preset {index} no longer deserializes; not applied");
            return;
        };
        self.apply_project_preset(next, window, cx);
    }

    /// An automation's Apply preset. The preset is on disk when this returns,
    /// not 250 ms later, because the rule's next action (an Export, say)
    /// reads the project from disk straight away.
    pub(crate) fn apply_preset_config(
        &mut self,
        config: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.project_ready() {
            return Err(crate::automation::EDITOR_LOADING.to_string());
        }
        let next = crate::presets::apply_preset(config, &self.project)
            .ok_or_else(|| "The preset could not be read".to_string())?;
        self.apply_project_preset(next, window, cx);
        self.pending_save
            .borrow_mut()
            .try_flush()
            .map_err(|error| tr::editor::window::save_failed(self.project_path.display(), error))
    }

    /// The built-in Default row: Cap's own look, with this project's timeline
    /// and clips kept.
    fn apply_default_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_look_preview(cx);
        let next = crate::presets::default_project_config(&self.project);
        self.apply_project_preset(next, window, cx);
    }

    pub(crate) fn apply_project_preset(
        &mut self,
        next: ProjectConfiguration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.presets_menu = None;
        self.refresh_animated_gradient_library();
        let previous_animated_gradient = self.animated_gradient_config().cloned();
        self.edit_project("apply-preset", window, cx, move |project| {
            *project = next.clone();
            true
        });
        self.sidebar.source_tab = crate::editor_sidebar::initial_source_tab(&self.project);
        self.close_color_picker(cx);
        self.remember_animated_gradient_selection(previous_animated_gradient, window, cx);
    }

    /// The submenu's store mutations: everything but Apply and the two
    /// dialog-opening rows.
    fn mutate_presets(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut crate::presets::PresetsStore),
    ) {
        let Some(menu) = self.presets_menu.as_mut() else {
            return;
        };
        mutate(&mut menu.store);
        if !menu.store.save() {
            tracing::warn!("the presets store could not be written");
        }
        menu.submenu = None;
        cx.notify();
    }

    fn open_preset_dialog(
        &mut self,
        dialog: PresetDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefill = match dialog {
            PresetDialog::Rename { index } => self
                .presets_menu
                .as_ref()
                .and_then(|menu| menu.store.presets.get(index))
                .map(|entry| entry.name.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        // The dropdown closes when its dialog opens, as Kobalte's does.
        self.end_look_preview(cx);
        self.presets_menu = None;
        self.preset_dialog = Some(dialog);
        if !matches!(dialog, PresetDialog::Delete { .. }) {
            self.preset_name_input.update(cx, |input, cx| {
                input.set_text(prefill, cx);
                input.focus_and_select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn commit_preset_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.preset_dialog else {
            return;
        };
        let name = self.preset_name_input.read(cx).text().trim().to_string();
        match dialog {
            PresetDialog::Create { default } => {
                if name.is_empty() {
                    return;
                }
                let config = crate::presets::preset_config(&self.project);
                let mut store = crate::presets::PresetsStore::load();
                store.create(name, config, default);
                if !store.save() {
                    tracing::warn!("the presets store could not be written");
                }
            }
            PresetDialog::Rename { index } => {
                if name.is_empty() {
                    return;
                }
                let mut store = crate::presets::PresetsStore::load();
                store.rename(index, name);
                if !store.save() {
                    tracing::warn!("the presets store could not be written");
                }
            }
            PresetDialog::Delete { index } => {
                let mut store = crate::presets::PresetsStore::load();
                store.delete(index);
                if !store.save() {
                    tracing::warn!("the presets store could not be written");
                }
            }
            PresetDialog::Style(dialog) => {
                if !self.commit_style_dialog(dialog, &name, window, cx) {
                    return;
                }
            }
        }
        self.preset_dialog = None;
        let focus = self.focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn scene_available(&self) -> bool {
        timeline::scene_available(&self.project, self.has_camera)
    }

    pub(crate) fn toggle_track(
        &mut self,
        kind: TrackKind,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            TrackKind::Caption => {
                self.edit_project("caption-enabled", window, cx, move |project| {
                    let captions = project
                        .captions
                        .get_or_insert_with(cap_project::CaptionsData::default);
                    if captions.settings.enabled == next {
                        return false;
                    }
                    captions.settings.enabled = next;
                    true
                });
                self.tracks.caption = next;
            }
            TrackKind::Keyboard => {
                self.edit_project("keyboard-enabled", window, cx, move |project| {
                    let keyboard = project
                        .keyboard
                        .get_or_insert_with(cap_project::KeyboardData::default);
                    if keyboard.settings.enabled == next {
                        return false;
                    }
                    keyboard.settings.enabled = next;
                    true
                });
                self.tracks.keyboard = next;
                if next {
                    self.generate_keyboard_segments_if_empty(window, cx);
                }
            }
            TrackKind::Scene => self.tracks.scene = next,
            // Showing the lane is all the tile does: an empty lane draws its
            // own two openings, and hiding one that has shots keeps them.
            TrackKind::ThreeD => self.tracks.three_d = next,
            _ => return,
        }
        if !next
            && self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.track == kind)
        {
            self.set_selection(None, cx);
        }
        self.rebuild_timeline();
        cx.notify();
        window.refresh();
    }

    fn add_track_kind(&mut self, kind: TrackKind, window: &mut Window, cx: &mut Context<Self>) {
        match kind {
            TrackKind::Style | TrackKind::Image => {
                let lane_count = self.tracks.count(kind);
                let segments = self.timeline.segments(kind);
                let length = 3.0;
                let lane = (0..lane_count)
                    .find(|lane| {
                        !segments.iter().any(|segment| {
                            segment.lane == *lane
                                && segment.end > self.playhead
                                && segment.start < self.playhead + length
                        })
                    })
                    .unwrap_or(lane_count);
                if kind == TrackKind::Style {
                    self.add_style_at(lane, self.playhead, window, cx);
                } else {
                    self.import_image_for_lane(lane, self.playhead, window, cx);
                }
            }
            TrackKind::Audio => {
                let segments = self
                    .project
                    .timeline
                    .as_ref()
                    .map(|timeline| timeline.audio_segments.as_slice())
                    .unwrap_or(&[]);
                let lane_count = self.tracks.audio.max(edits::used_lane_count(segments));
                let lane = (0..lane_count)
                    .find(|lane| !segments.iter().any(|segment| segment.track == *lane))
                    .unwrap_or(lane_count);
                self.tracks.audio = lane_count.max(lane + 1);
                self.rebuild_timeline();
                self.open_audio_picker(lane, self.playhead, window, cx);
            }
            TrackKind::Text | TrackKind::Mask => {
                self.add_overlay_segment(kind, window, cx);
            }
            TrackKind::Shape => self.add_shape_at_playhead(window, cx),
            TrackKind::Keyboard => {
                self.tracks.keyboard = true;
                self.rebuild_timeline();
                let at = self.playhead;
                self.open_key_prompt(at, window, cx);
            }
            _ => {}
        }
        cx.notify();
        window.refresh();
    }

    fn add_overlay_segment(
        &mut self,
        kind: TrackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            return;
        }
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let viewport_width: f32 = window.viewport_size().width.into();
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let total = self.total_duration();
        let length = (1.0_f64).max(secs_per_pixel * 80.);
        let time = self.playhead.max(0.0);
        let lane_count = match kind {
            TrackKind::Text => self
                .tracks
                .text
                .max(edits::used_lane_count(&timeline.text_segments)),
            TrackKind::Mask => self
                .tracks
                .mask
                .max(edits::used_lane_count(&timeline.mask_segments)),
            TrackKind::Shape => self
                .tracks
                .shape
                .max(edits::used_lane_count(&timeline.shape_segments)),
            _ => return,
        };

        let mut lane = lane_count;
        let mut placement = None;
        for index in 0..lane_count {
            let candidate = match kind {
                TrackKind::Text => {
                    let lane_segments: Vec<_> = timeline
                        .text_segments
                        .iter()
                        .filter(|segment| segment.track == index)
                        .cloned()
                        .collect();
                    edits::place_segment_at_time(&lane_segments, time, length, total)
                }
                TrackKind::Mask => {
                    let lane_segments: Vec<_> = timeline
                        .mask_segments
                        .iter()
                        .filter(|segment| segment.track == index)
                        .cloned()
                        .collect();
                    edits::place_segment_at_time(&lane_segments, time, length, total)
                }
                TrackKind::Shape => {
                    let lane_segments: Vec<_> = timeline
                        .shape_segments
                        .iter()
                        .filter(|segment| segment.track == index)
                        .cloned()
                        .collect();
                    edits::place_segment_at_time(&lane_segments, time, length, total)
                }
                _ => None,
            };
            if let Some(found) = candidate {
                lane = index;
                placement = Some(found);
                break;
            }
        }
        if placement.is_none() {
            placement = edits::place_segment_at_time(
                &[] as &[cap_project::TextSegment],
                time,
                length,
                total,
            );
        }
        let Some((start, end)) = placement else {
            match kind {
                TrackKind::Text => self.tracks.text += 1,
                TrackKind::Mask => self.tracks.mask += 1,
                TrackKind::Shape => self.tracks.shape += 1,
                _ => {}
            }
            self.rebuild_timeline();
            return;
        };

        self.tracks.text = if kind == TrackKind::Text {
            lane_count.max(lane + 1)
        } else {
            self.tracks.text
        };
        self.tracks.mask = if kind == TrackKind::Mask {
            lane_count.max(lane + 1)
        } else {
            self.tracks.mask
        };
        self.tracks.shape = if kind == TrackKind::Shape {
            lane_count.max(lane + 1)
        } else {
            self.tracks.shape
        };

        let new_shape =
            (kind == TrackKind::Shape).then(|| self.new_shape_segment(start, end, lane));
        let reveal = new_shape
            .as_ref()
            .map(|shape| (shape.animation_in_duration, shape.animation_out_duration));
        let inserted = self.edit(
            |timeline| {
                let index = match kind {
                    TrackKind::Shape => match new_shape {
                        Some(shape) => edits::insert_shape_segment(timeline, shape),
                        None => return false,
                    },
                    TrackKind::Text => edits::insert_text_segment(
                        timeline,
                        crate::style_presets::new_text_segment(start, end, lane),
                    ),
                    TrackKind::Mask => edits::insert_mask_segment(
                        timeline,
                        crate::style_presets::new_mask_segment(start, end, lane),
                    ),
                    _ => return false,
                };
                let _ = index;
                true
            },
            window,
            cx,
        );
        if !inserted {
            return;
        }
        let index = match kind {
            TrackKind::Text => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| {
                    timeline
                        .text_segments
                        .iter()
                        .rposition(|segment| segment.start == start && segment.track == lane)
                })
                .unwrap_or(0),
            TrackKind::Mask => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| {
                    timeline
                        .mask_segments
                        .iter()
                        .rposition(|segment| segment.start == start && segment.track == lane)
                })
                .unwrap_or(0),
            TrackKind::Shape => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| {
                    timeline
                        .shape_segments
                        .iter()
                        .rposition(|segment| segment.start == start && segment.track == lane)
                })
                .unwrap_or(0),
            _ => 0,
        };
        self.set_selection(Some(Selection::single(kind, index)), cx);
        if kind == TrackKind::Text {
            self.reveal_style_panel(window, cx);
        }
        let target = match reveal {
            Some((animation_in, animation_out)) => {
                crate::editor_shapes::reveal_time(time, start, end, animation_in, animation_out)
            }
            None => {
                let pad = 0.15_f64.min(length / 4.0);
                time.max(start + pad).min(end - pad)
            }
        };
        if (target - time).abs() > f64::EPSILON {
            self.seek_to_time(target, cx);
        }
        self.view.preview_time = None;
        self.note_edit("add-track", Some(kind));
    }

    fn add_style_at(&mut self, lane: u32, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            return;
        }
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        let segments: Vec<_> = timeline
            .style_segments
            .iter()
            .filter(|segment| segment.track == lane)
            .cloned()
            .collect();
        let total = self.total_duration();
        let Some((start, end)) = edits::place_segment_at_time(&segments, time, 3.0, total) else {
            return;
        };
        self.tracks.style = self.tracks.style.max(lane + 1);
        let mut index = 0;
        if self.edit(
            |timeline| {
                index = edits::insert_style_segment(
                    timeline,
                    crate::style_presets::new_style_segment(start, end, lane),
                );
                true
            },
            window,
            cx,
        ) {
            self.set_selection(Some(Selection::single(TrackKind::Style, index)), cx);
            self.seek_to_time(start, cx);
        }
    }

    fn import_image_for_lane(
        &mut self,
        lane: u32,
        time: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pick_timeline_image(None, lane, time, window, cx);
    }

    pub(crate) fn replace_timeline_image(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(segment) = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.image_segments.get(index))
        else {
            return;
        };
        let Ok(fingerprint) = serde_json::to_string(segment) else {
            return;
        };
        self.pick_timeline_image(
            Some((index, fingerprint)),
            segment.track,
            segment.start,
            window,
            cx,
        );
    }

    pub(crate) fn refresh_image_asset_status(&mut self) {
        self.sidebar.image_asset_status = self
            .selection
            .as_ref()
            .filter(|selection| selection.track == TrackKind::Image && selection.indices.len() == 1)
            .and_then(|selection| {
                self.project
                    .timeline
                    .as_ref()?
                    .image_segments
                    .get(selection.indices[0])
            })
            .map(|segment| {
                (
                    segment.path.clone(),
                    self.project_path.join(&segment.path).is_file(),
                )
            });
    }

    fn pick_timeline_image(
        &mut self,
        replace: Option<(usize, String)>,
        lane: u32,
        time: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.picking_image {
            return;
        }
        self.end_field_edit(cx);
        self.close_color_picker(cx);
        self.sidebar.image_import_error = None;
        self.sidebar.picking_image = true;
        let project_path = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let source = crate::platform::open_file_panel_async(
                &[(
                    tr::editor::window::image::filter(),
                    crate::import::OVERLAY_IMAGE_EXTENSIONS,
                )],
                None,
                cx,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let source = crate::import::pick_import_file(
                &[(
                    tr::editor::window::image::filter(),
                    crate::import::OVERLAY_IMAGE_EXTENSIONS,
                )],
                cx,
            )
            .await;
            if this.update_in(cx, |_, _, _| ()).is_err() {
                return;
            }
            let imported = match source {
                Some(source) => {
                    this.update_in(cx, |this, _, cx| {
                        crate::library::release_fresh_blank(&this.project_path, cx);
                    })
                    .ok();
                    Some(
                        cx.background_executor()
                            .spawn(async move {
                                crate::import::import_editor_image(&project_path, &source)
                            })
                            .await,
                    )
                }
                None => None,
            };
            this.update_in(cx, |this, window, cx| {
                this.sidebar.picking_image = false;
                match imported {
                    Some(Ok(imported)) => {
                        if let Some((index, fingerprint)) = replace {
                            if edits::replace_image_asset(
                                &mut this.project,
                                index,
                                &fingerprint,
                                imported.path,
                                imported.name,
                            ) {
                                this.project_changed(window, cx);
                                this.refresh_image_asset_status();
                            } else {
                                this.sidebar.image_import_error =
                                    Some(tr::editor::window::image::changed().into());
                                cx.notify();
                            }
                        } else {
                            this.commit_image_import(lane, time, imported, window, cx);
                        }
                    }
                    Some(Err(error)) => {
                        this.sidebar.image_import_error = Some(error);
                        cx.notify();
                    }
                    None => cx.notify(),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn commit_image_import(
        &mut self,
        mut lane: u32,
        time: f64,
        imported: crate::import::ImportedEditorImage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            self.sidebar.image_import_error =
                Some(tr::editor::window::image::recording_unavailable().into());
            cx.notify();
            return;
        }
        let total = self.total_duration();
        if total <= 0.0 {
            self.sidebar.image_import_error =
                Some(tr::editor::window::image::recording_unavailable().into());
            cx.notify();
            return;
        }
        let Some(timeline) = self.project.timeline.as_ref() else {
            self.sidebar.image_import_error =
                Some(tr::editor::window::image::recording_unavailable().into());
            cx.notify();
            return;
        };
        let length = 3.0;
        let mut segments: Vec<_> = timeline
            .image_segments
            .iter()
            .filter(|segment| segment.track == lane)
            .cloned()
            .collect();
        if edits::place_segment_at_time(&segments, time, length, total).is_none() {
            lane = self
                .tracks
                .image
                .max(edits::used_lane_count(&timeline.image_segments));
            segments.clear();
        }
        let Some((start, end)) = edits::place_segment_at_time(&segments, time, length, total)
        else {
            return;
        };
        let output = self
            .frame_layout
            .map_or([1920, 1080], |layout| layout.output_size);
        let ratio = f64::from(imported.width) / f64::from(imported.height) * f64::from(output[1])
            / f64::from(output[0]);
        let size = if ratio >= 1.0 {
            cap_project::XY::new(0.3, 0.3 / ratio)
        } else {
            cap_project::XY::new(0.3 * ratio, 0.3)
        };
        self.tracks.image = self.tracks.image.max(lane + 1);
        let mut index = 0;
        if self.edit(
            |timeline| {
                index = edits::insert_image_segment(
                    timeline,
                    cap_project::ImageSegment {
                        start,
                        end,
                        track: lane,
                        path: imported.path,
                        name: imported.name,
                        size,
                        ..Default::default()
                    },
                );
                true
            },
            window,
            cx,
        ) {
            self.sidebar.image_import_error = None;
            self.set_selection(Some(Selection::single(TrackKind::Image, index)), cx);
            self.seek_to_time(start, cx);
        }
    }

    fn commit_audio_import(
        &mut self,
        lane: u32,
        at: f64,
        imported: ImportedAudio,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_source = imported.duration.is_finite() && imported.duration > 0.0;
        let start = at.max(0.0);
        let length = if has_source {
            imported.duration
        } else {
            (self.total_duration() - start).max(edits::MIN_AUDIO_SEGMENT_DURATION)
        };
        let end = start + length;
        let segments = self
            .project
            .timeline
            .as_ref()
            .map_or(&[][..], |timeline| timeline.audio_segments.as_slice());
        let lane = if segments
            .iter()
            .any(|segment| segment.track == lane && segment.end > start && segment.start < end)
        {
            edits::free_lane(segments, start, end)
        } else {
            lane
        };
        let path = imported.path.clone();
        let inserted = self.edit(
            |timeline| {
                edits::insert_audio_segment(
                    timeline,
                    edits::default_audio_segment(
                        start,
                        end,
                        lane,
                        imported.path,
                        imported.name,
                        has_source.then_some(imported.duration),
                    ),
                );
                true
            },
            window,
            cx,
        );
        if !inserted {
            return;
        }
        let segments = self
            .project
            .timeline
            .as_ref()
            .map(|timeline| timeline.audio_segments.as_slice())
            .unwrap_or(&[]);
        self.tracks.audio = edits::used_lane_count(segments).max(lane + 1);
        if let Some(index) = segments.iter().rposition(|segment| {
            segment.track == lane && segment.start == start && segment.path == path
        }) {
            self.set_selection(Some(Selection::single(TrackKind::Audio, index)), cx);
        }
        self.rebuild_timeline();
        self.reveal_audio_lane(lane);
        self.note_edit("add-audio", Some(TrackKind::Audio));
        cx.notify();
        window.refresh();
    }

    fn open_clip_speed(
        &mut self,
        index: usize,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .clip_speed
            .as_ref()
            .is_some_and(|menu| menu.index == index)
        {
            self.clip_speed = None;
            cx.notify();
            return;
        }
        self.open_clip_menu_at(index, origin, window, cx);
    }

    /// Opens (or re-anchors) the clip menu at `origin`: the cog's press, or a
    /// right-click anywhere on the clip.
    fn open_clip_menu_at(
        &mut self,
        index: usize,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        self.text_menu = None;
        let menu = clip_menu_placement(index, origin, window.viewport_size(), CLIP_MENU_WIDTH);
        tracing::info!(
            index,
            left = f32::from(menu.left),
            anchor = ?menu.anchor,
            "clip menu opened"
        );
        self.clip_speed = Some(menu);
        cx.notify();
    }

    /// `CAP_GPUI_AUTO_ADD_TRACK` (see `app_windows::drive_auto_sidebar`).
    pub(crate) fn auto_add_track(
        &mut self,
        spec: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if spec == "type-keys" {
            self.open_key_prompt(0.0, window, cx);
            return;
        }
        // `looks[:<index>]`: the Presets menu, previewing that look.
        if let Some(look) = spec.strip_prefix("looks") {
            let viewport = window.viewport_size();
            self.open_presets_menu(point(viewport.width - px(120.), px(40.)), window, cx);
            if let Ok(index) = look.trim_start_matches(':').parse::<usize>() {
                self.preview_look(index, cx);
            }
            return;
        }
        self.open_add_track(window, cx);
        let kind = match spec {
            "style" => TrackKind::Style,
            "image" => TrackKind::Image,
            "caption" => TrackKind::Caption,
            "keyboard" => TrackKind::Keyboard,
            "text" => TrackKind::Text,
            "mask" => TrackKind::Mask,
            "shape" => TrackKind::Shape,
            "audio" => TrackKind::Audio,
            "scene" => TrackKind::Scene,
            "3d" => TrackKind::ThreeD,
            _ => return,
        };
        self.add_track = None;
        if kind.supports_multiple() {
            self.add_track_kind(kind, window, cx);
        } else {
            self.toggle_track(kind, !self.tracks.is_active(kind), window, cx);
        }
        self.player_panel_hovered = true;
        cx.notify();
    }

    /// `CAP_GPUI_AUTO_CLIP_MENU` (see `app_windows::drive_auto_sidebar`).
    pub(crate) fn auto_clip_menu(
        &mut self,
        spec: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (index, split) = match spec.split_once(':') {
            Some((index, flag)) => (index, flag == "split"),
            None => (spec, false),
        };
        let index = index.parse::<usize>().unwrap_or(0);
        if split {
            let total = self.timeline.total_duration;
            if self.edit(
                |timeline| edits::split_clip_segment(timeline, total * 0.4, Some(0)),
                window,
                cx,
            ) {
                self.note_edit("split", Some(TrackKind::Clip));
            }
        }
        let viewport = window.viewport_size();
        let Some(clip) = self.timeline.clips.get(index) else {
            return;
        };
        let viewport_width = f32::from(viewport.width);
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let mid = (clip.start + clip.end) / 2.;
        let x = timeline::content_left()
            + ((mid - self.view.transform.position) / secs_per_pixel) as f32;
        let origin = point(px(x), viewport.height - px(120.));
        self.set_selection(Some(Selection::single(TrackKind::Clip, index)), cx);
        self.open_clip_menu_at(index, origin, window, cx);
    }

    /// A click on a card in the panel's Clips tab: select that clip on the
    /// timeline and move the playhead to its first frame, scrolling the strip
    /// when the clip starts outside the visible window.
    pub(crate) fn select_clip_from_panel(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(start) = self.timeline.clips.get(index).map(|clip| clip.start) else {
            return;
        };
        self.set_selection(Some(Selection::single(TrackKind::Clip, index)), cx);
        let Transform { zoom, position } = self.view.transform;
        if start < position || start > position + zoom * 0.9 {
            let total = self.total_duration();
            self.view.transform.set_position(start - zoom * 0.1, total);
        }
        self.seek_to_time(start, cx);
        cx.notify();
    }

    /// `onContextMenu` on a clip's `SegmentRoot` (`TL/ClipTrack.tsx`): select
    /// the clip unless it is already part of the selection, then open its
    /// menu at the pointer. Split mode keeps every press for the cut.
    fn track_context_menu(
        &mut self,
        kind: TrackKind,
        lane: u32,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.split_mode || self.transport.is_none() {
            return;
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let secs_per_pixel = self.secs_per_pixel(viewport_width);
        let x = self.content_x(f32::from(event.position.x));
        let hit = edits::hit_test(
            &timeline::drawn_segments(kind, self.timeline.segments(kind), secs_per_pixel),
            lane,
            x,
            self.view.transform.position,
            secs_per_pixel,
        );
        cx.stop_propagation();
        self.range.menu = None;
        let (Hit::Body { index } | Hit::Handle { index, .. }) = hit else {
            self.open_timeline_menu(event.position, window, cx);
            return;
        };
        if self
            .range
            .group
            .iter()
            .any(|selection| selection.contains(kind, index))
        {
            self.open_timeline_menu(event.position, window, cx);
            return;
        }
        let already_selected = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.contains(kind, index));
        if !already_selected {
            self.set_selection(Some(Selection::single(kind, index)), cx);
        }
        match kind {
            TrackKind::Clip => self.open_clip_menu_at(index, event.position, window, cx),
            TrackKind::Text => self.open_text_menu_at(index, event.position, window, cx),
            _ => self.open_timeline_menu(event.position, window, cx),
        }
    }

    fn open_text_menu_at(
        &mut self,
        index: usize,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        self.clip_speed = None;
        self.add_track = None;
        let indices = self
            .selection
            .as_ref()
            .filter(|selection| selection.contains(TrackKind::Text, index))
            .map_or_else(|| vec![index], |selection| selection.indices.clone());
        self.text_menu = Some(OpenTextMenu {
            index,
            indices,
            placement: clip_menu_placement(index, origin, window.viewport_size(), TEXT_MENU_WIDTH),
        });
        cx.notify();
    }

    fn copy_text_style(&mut self, index: usize) {
        let segment = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.text_segments.get(index));
        let Some(segment) = segment else {
            return;
        };
        self.text_style_clipboard = Some(crate::editor_panels::TextStyle::of(segment));
        tracing::info!(index, "text style copied");
    }

    fn paste_text_style(&mut self, indices: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        let Some(style) = self.text_style_clipboard.clone() else {
            return;
        };
        let mut changed = false;
        self.edit_project("text-paste-style", window, cx, |project| {
            let Some(timeline) = project.timeline.as_mut() else {
                return false;
            };
            for index in indices {
                if let Some(segment) = timeline.text_segments.get_mut(*index)
                    && style.apply_to(segment)
                {
                    changed = true;
                }
            }
            changed
        });
        if changed {
            self.note_edit("text-paste-style", Some(TrackKind::Text));
        }
    }

    fn render_text_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.text_menu.as_ref()?;
        let theme = self.theme;
        let timeline = self.project.timeline.as_ref()?;
        let segment = timeline.text_segments.get(menu.index)?;
        let index = menu.index;
        let indices = menu.indices.clone();
        let count = indices.len();
        let can_paste = self.text_style_clipboard.is_some();
        let title: SharedString = if count > 1 {
            tr::editor::window::text_menu::segments(count).into()
        } else {
            let content = segment.content.trim();
            if content.is_empty() {
                tr::editor::window::text_menu::untitled().into()
            } else {
                content.to_string().into()
            }
        };
        let summary = crate::editor_clips::format_clip_duration(segment.end - segment.start);
        let paste_label: &'static str = if count > 1 {
            tr::editor::window::text_menu::paste_style_all()
        } else {
            tr::editor::window::text_menu::paste_style()
        };
        let delete_label: &'static str = if count > 1 {
            tr::editor::window::text_menu::delete_segments()
        } else {
            tr::editor::window::text_menu::delete_segment()
        };
        let divider = || div().h(px(1.)).bg(Hsla::from(theme.editor.line));

        let mut card = div()
            .id("text-menu-popover")
            .absolute()
            .left(menu.placement.left)
            .w(px(TEXT_MENU_WIDTH))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.editor.pop_line())
            .bg(theme.editor.pop_bg())
            .p(px(6.))
            .shadow(theme.editor.pop_shadow())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.stop_propagation()),
            );
        card = match menu.placement.anchor {
            ClipMenuAnchor::Above { bottom } => card.bottom(bottom),
            ClipMenuAnchor::Below { top } => card.top(top),
        };

        let paste_indices = indices.clone();
        let card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .pt(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.editor.text_1))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(Hsla::from(theme.editor.text_3))
                            .child(summary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        clip_menu_row(
                            &theme,
                            "text-menu-copy-style",
                            "icons/copy.svg",
                            tr::editor::window::text_menu::copy_style(),
                            ClipMenuTrailing::None,
                            true,
                            false,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.text_menu = None;
                                this.copy_text_style(index);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        clip_menu_row(
                            &theme,
                            "text-menu-paste-style",
                            "icons/clipboard-paste.svg",
                            paste_label,
                            if can_paste {
                                ClipMenuTrailing::None
                            } else {
                                ClipMenuTrailing::Hint(
                                    tr::editor::window::text_menu::copy_style_first(),
                                )
                            },
                            can_paste,
                            false,
                        )
                        .when(can_paste, |this| {
                            this.on_click(cx.listener(move |this, _, window, cx| {
                                this.text_menu = None;
                                this.paste_text_style(&paste_indices, window, cx);
                                cx.notify();
                            }))
                        }),
                    ),
            )
            .child(divider())
            .child(
                clip_menu_row(
                    &theme,
                    "text-menu-delete",
                    "icons/trash.svg",
                    delete_label,
                    ClipMenuTrailing::Kbd("backspace"),
                    true,
                    true,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.text_menu = None;
                    this.delete_selection(window, cx);
                    cx.notify();
                })),
            );

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("text-menu-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.text_menu = None;
                            cx.notify();
                        })),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn set_clip_timescale(
        &mut self,
        index: usize,
        timescale: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        if !edits::set_clip_segment_timescale(timeline, index, timescale) {
            return;
        }
        self.project_changed(window, cx);
        self.note_edit("clip-speed", Some(TrackKind::Clip));
    }

    pub(crate) fn set_clip_volume(
        &mut self,
        index: usize,
        volume: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        if !edits::set_clip_volume(timeline, index, volume) {
            return;
        }
        self.project_changed(window, cx);
        self.note_edit("clip-volume", Some(TrackKind::Clip));
    }

    fn open_clip_voice_eq(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.clip_speed = None;
        self.reveal_style_panel(window, cx);
        if self.sidebar.tab != crate::editor_sidebar::SidebarTab::Audio
            && let Some(position) = crate::editor_sidebar::SidebarTab::ALL
                .iter()
                .position(|tab| *tab == crate::editor_sidebar::SidebarTab::Audio)
        {
            self.select_sidebar_tab(position, window, cx);
        }
        self.set_selection(Some(Selection::single(TrackKind::Clip, index)), cx);
        cx.notify();
    }

    fn set_clip_muted(
        &mut self,
        index: usize,
        muted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        if !edits::set_clip_muted(timeline, index, muted) {
            return;
        }
        self.project_changed(window, cx);
        self.note_edit("clip-mute", Some(TrackKind::Clip));
    }

    fn set_clip_speed_audio_mode(
        &mut self,
        index: usize,
        mode: ClipSpeedAudioMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        if !edits::set_clip_segment_speed_audio_mode(timeline, index, mode) {
            return;
        }
        self.project_changed(window, cx);
        self.note_edit("clip-speed-audio", Some(TrackKind::Clip));
    }

    fn set_clip_hide_cursor(
        &mut self,
        index: usize,
        hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        if !edits::set_clip_hide_cursor(timeline, index, hidden) {
            return;
        }
        self.project_changed(window, cx);
        self.note_edit("clip-hide-cursor", Some(TrackKind::Clip));
    }

    /// The clip menu's transition chips (`setClipTransition`,
    /// `TL/ClipTrack.tsx`): a `kind` transition `duration` long on clip
    /// `index`'s leading boundary, or, with `None`, no transition.
    pub(crate) fn set_clip_transition(
        &mut self,
        index: usize,
        transition: Option<(cap_project::ClipTransitionType, f64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        let changed = match transition {
            Some((kind, duration)) => {
                crate::editor_clips::set_clip_transition(timeline, index, kind, duration)
            }
            None => crate::editor_clips::drop_clip_transition(timeline, index),
        };
        if !changed {
            return;
        }
        self.project_changed(window, cx);
        self.note_edit("clip-transition", Some(TrackKind::Clip));
    }

    fn merge_clip(
        &mut self,
        index: usize,
        direction: edits::ClipMergeDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clip_speed = None;
        let mut merged = None;
        let changed = self.edit(
            |timeline| {
                merged = edits::merge_clip_segments(timeline, index, direction);
                merged.is_some()
            },
            window,
            cx,
        );
        if !changed {
            cx.notify();
            return;
        }
        if let Some(kept) = merged {
            self.set_selection(Some(Selection::single(TrackKind::Clip, kept)), cx);
        }
        self.note_edit("clip-merge", Some(TrackKind::Clip));
    }

    fn split_clip_at_playhead(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clip_speed = None;
        let time = self.split_time();
        if self.edit(
            |timeline| edits::split_clip_segment(timeline, time, Some(index)),
            window,
            cx,
        ) {
            self.set_selection(None, cx);
            self.note_edit("split", Some(TrackKind::Clip));
        }
        cx.notify();
    }

    fn render_clip_speed_overlays(
        &self,
        model: &timeline::TimelineModel,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let lane_width = timeline::content_width(viewport_width);
        let secs_per_pixel = self.view.transform.secs_per_pixel(lane_width);
        let open = self.clip_speed.as_ref().map(|menu| menu.index);
        let hovered = match self.hovered_segment {
            Some((TrackKind::Clip, _, index)) => Some(index),
            _ => None,
        };
        let mut layer = div()
            .absolute()
            .left(px(timeline::TRACK_GUTTER))
            .right_0()
            .top_0()
            .bottom_0()
            .overflow_hidden();
        for (index, segment) in model.clips.iter().enumerate() {
            if !self
                .view
                .transform
                .segment_visible(segment.start, segment.end)
            {
                continue;
            }
            let active = open == Some(index);
            if !active && hovered != Some(index) {
                continue;
            }
            let x = ((segment.start - self.view.transform.position) / secs_per_pixel) as f32;
            let width = ((segment.end - segment.start) / secs_per_pixel) as f32;
            let end = (x + width).min(lane_width);
            let visible = end - x.max(0.);
            if visible < 40. {
                continue;
            }
            let compact = visible < 72.;
            let button_size = if compact { 18. } else { 22. };
            let button_left = end - button_size - edits::HANDLE_HIT_PX as f32;
            layer = layer.child(
                div()
                    .id(gpui::ElementId::NamedInteger(
                        "clip-settings".into(),
                        index as u64,
                    ))
                    .absolute()
                    .left(px(button_left))
                    .bottom(px(if compact { 4. } else { 6. }))
                    .size(px(button_size))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .border_1()
                    .border_color(Hsla::from(self.theme.editor.line))
                    .bg(Hsla::from(self.theme.editor.card))
                    .when(active, |this| {
                        this.bg(Hsla::from(self.theme.editor.ctl_active))
                    })
                    .hover(|this| this.bg(Hsla::from(self.theme.editor.ctl_hover)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_clip_speed(index, event.position, window, cx);
                        }),
                    )
                    .child(
                        svg()
                            .path("icons/settings.svg")
                            .size(px(12.))
                            .text_color(Hsla::from(self.theme.editor.text_2)),
                    ),
            );
        }
        layer.into_any_element()
    }

    fn render_clip_speed_popover(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.clip_speed?;
        let theme = self.theme;
        let timeline = self.project.timeline.as_ref()?;
        let segment = timeline.segments.get(menu.index)?;
        let index = menu.index;
        let timescale = segment.timescale;
        let muted = edits::clip_is_muted(segment);
        let audio_mode = segment.speed_audio_mode.unwrap_or_default();
        let cursor_hidden = segment.hides_cursor();
        let voice_eq_active = segment.active_voice_eq().is_some();
        let voice_eq_summary = crate::editor_voice_eq::voice_eq_summary(segment);
        let has_microphone = self.summary().is_some_and(|summary| summary.has_microphone);
        let normal_speed = (timescale - 1.0).abs() < f64::EPSILON;
        let title = match self.timeline.clips.get(index).map(|clip| &clip.detail) {
            Some(timeline::SegmentDetail::Clip { name, .. }) => name.clone(),
            _ => SharedString::from(crate::editor_clips::display_name(&timeline.segments, index)),
        };
        let duration = crate::editor_clips::format_clip_duration(segment.end - segment.start);
        let summary = if normal_speed {
            duration
        } else {
            format!("{duration} · {}", format_clip_speed(timescale))
        };
        let playhead = self.split_time();
        let can_split = self
            .timeline
            .clips
            .get(index)
            .is_some_and(|clip| playhead > clip.start && playhead < clip.end);
        let can_trim =
            edits::clip_at_output(timeline, self.playhead).is_some_and(|(clip, _)| clip == index);
        let merge_previous = edits::clip_merge_blocker(
            &timeline.segments,
            index,
            edits::ClipMergeDirection::Previous,
        );
        let merge_next =
            edits::clip_merge_blocker(&timeline.segments, index, edits::ClipMergeDirection::Next);
        let can_delete = timeline.segments.len() > 1;
        let transition = timeline.effective_transition(index);
        let transition_room = crate::editor_clips::max_transition_duration(timeline, index);
        let can_transition = transition_room >= cap_project::MIN_CLIP_TRANSITION_DURATION;
        let rename_input = self
            .clips
            .rename_in_progress()
            .filter(|(editing, _)| *editing == index)
            .map(|(_, input)| input);
        let speeds = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0, 8.0];
        let audio_modes = [
            (
                ClipSpeedAudioMode::Mute,
                tr::editor::window::clip_menu::mute(),
            ),
            (
                ClipSpeedAudioMode::MaintainPitch,
                tr::editor::window::clip_menu::keep_pitch(),
            ),
            (
                ClipSpeedAudioMode::MatchSpeed,
                tr::editor::window::clip_menu::match_speed(),
            ),
        ];
        let chip = |id: SharedString, selected: bool, label: String| {
            div()
                .id(id)
                .flex_1()
                .rounded(px(6.))
                .px(px(6.))
                .py(px(4.))
                .text_size(px(11.5))
                .text_center()
                .whitespace_nowrap()
                .cursor_pointer()
                .bg(if selected {
                    theme.editor.pill_fill()
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |this| this.shadow(theme.editor.pill_shadow()))
                .text_color(Hsla::from(if selected {
                    theme.editor.text_1
                } else {
                    theme.editor.text_2
                }))
                .hover(|this| this.text_color(Hsla::from(theme.editor.text_1)))
                .child(label)
        };
        let chip_row = || {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .rounded(px(8.))
                .bg(Hsla::from(theme.editor.ctl))
                .p(px(2.))
        };
        let divider = || div().h(px(1.)).bg(Hsla::from(theme.editor.line));

        let mut card = div()
            .id("clip-speed-popover")
            .absolute()
            .left(menu.left)
            .w(px(CLIP_MENU_WIDTH))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.editor.pop_line())
            .bg(theme.editor.pop_bg())
            .p(px(6.))
            .shadow(theme.editor.pop_shadow())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.stop_propagation()),
            );
        card = match menu.anchor {
            ClipMenuAnchor::Above { bottom } => card.bottom(bottom),
            ClipMenuAnchor::Below { top } => card.top(top),
        };

        let card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .pt(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.editor.text_1))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(Hsla::from(theme.editor.text_3))
                            .child(summary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(chip_row().children(speeds.into_iter().map(|speed| {
                        let selected = (timescale - speed).abs() < 1e-6;
                        chip(
                            SharedString::from(format!("clip-speed-{speed}")),
                            selected,
                            format_clip_speed(speed),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.set_clip_timescale(index, speed, window, cx);
                            },
                        ))
                    }))),
            )
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(self.slider_field_disabled(
                        tr::editor::window::clip_menu::volume(),
                        crate::editor_sidebar::SliderKey::ClipVolume(index),
                        "%",
                        muted,
                        cx,
                    ))
                    .child(if normal_speed {
                        clip_menu_toggle_row(
                            &theme,
                            "clip-menu-mute",
                            "icons/volume-x.svg",
                            tr::editor::window::clip_menu::mute_clip(),
                            tr::editor::window::clip_menu::mute_clip_description(),
                            muted,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_clip_muted(index, !muted, window, cx);
                        }))
                        .into_any_element()
                    } else {
                        chip_row()
                            .children(audio_modes.into_iter().map(|(mode, label)| {
                                let selected = audio_mode == mode
                                    || (mode == ClipSpeedAudioMode::Mute && muted);
                                chip(
                                    SharedString::from(format!("clip-speed-audio-{label}")),
                                    selected,
                                    label.to_string(),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.set_clip_speed_audio_mode(index, mode, window, cx);
                                    },
                                ))
                            }))
                            .into_any_element()
                    })
                    .when(has_microphone, |section| {
                        section.child(
                            div()
                                .id("clip-menu-voice-eq")
                                .h(px(40.))
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .rounded(px(8.))
                                .px(px(8.))
                                .cursor_pointer()
                                .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
                                .child(
                                    svg()
                                        .path("icons/sliders-horizontal.svg")
                                        .size(px(14.))
                                        .flex_none()
                                        .text_color(Hsla::from(if voice_eq_active {
                                            theme.editor.accent_ink
                                        } else {
                                            theme.editor.text_2
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(Hsla::from(theme.editor.text_1))
                                                .child(tr::editor::window::clip_menu::voice_eq()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(Hsla::from(theme.editor.text_3))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(voice_eq_summary),
                                        ),
                                )
                                .child(
                                    svg()
                                        .path("icons/chevron-right.svg")
                                        .size(px(12.))
                                        .flex_none()
                                        .text_color(Hsla::from(theme.editor.text_3)),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_clip_voice_eq(index, window, cx);
                                })),
                        )
                    }),
            )
            .child(divider())
            .child(
                div().flex().flex_col().gap(px(4.)).child(
                    clip_menu_toggle_row(
                        &theme,
                        "clip-menu-hide-cursor",
                        "icons/mouse-pointer-ban.svg",
                        tr::editor::window::clip_menu::hide_cursor(),
                        tr::editor::window::clip_menu::hide_cursor_description(),
                        cursor_hidden,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_clip_hide_cursor(index, !cursor_hidden, window, cx);
                    })),
                ),
            )
            .when(index > 0 && can_transition, |card| {
                card.child(
                    clip_menu_row(
                        &theme,
                        "clip-menu-transition",
                        "icons/arrow-left-right.svg",
                        tr::editor::window::clip_menu::transition(),
                        ClipMenuTrailing::Value(transition.map_or(
                            tr::editor::window::clip_menu::transition_none(),
                            |current| transitions::transition_label(current.kind),
                        )),
                        true,
                        false,
                    )
                    .on_click(cx.listener(
                        move |this, event: &gpui::ClickEvent, window, cx| {
                            this.clip_speed = None;
                            this.edit_transition_at(index, event.position(), window, cx);
                        },
                    )),
                )
            })
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        clip_menu_row(
                            &theme,
                            "clip-menu-split",
                            "icons/scissors.svg",
                            tr::editor::window::clip_menu::split(),
                            ClipMenuTrailing::Gated(
                                &["C"],
                                tr::editor::window::clip_menu::split_hint(),
                            ),
                            can_split,
                            false,
                        )
                        .when(can_split, |this| {
                            this.on_click(cx.listener(move |this, _, window, cx| {
                                this.split_clip_at_playhead(index, window, cx);
                            }))
                        }),
                    )
                    .children(
                        [
                            (
                                "clip-menu-trim-start",
                                "icons/arrow-left-to-line.svg",
                                tr::editor::window::timeline_menu::trim_start(),
                                &["Q"],
                                edits::TrimSide::Start,
                            ),
                            (
                                "clip-menu-trim-end",
                                "icons/arrow-right-to-line.svg",
                                tr::editor::window::timeline_menu::trim_end(),
                                &["W"],
                                edits::TrimSide::End,
                            ),
                        ]
                        .map(|(id, icon, label, key, side)| {
                            clip_menu_row(
                                &theme,
                                id,
                                icon,
                                label,
                                ClipMenuTrailing::Gated(
                                    key,
                                    tr::editor::window::clip_menu::split_hint(),
                                ),
                                can_trim,
                                false,
                            )
                            .when(can_trim, |this| {
                                this.on_click(cx.listener(move |this, _, window, cx| {
                                    this.clip_speed = None;
                                    this.trim_to_playhead(side, window, cx);
                                    cx.notify();
                                }))
                            })
                        }),
                    )
                    .child(
                        clip_menu_row(
                            &theme,
                            "clip-menu-merge-previous",
                            "icons/arrow-left-to-line.svg",
                            tr::editor::window::clip_menu::merge_previous(),
                            merge_previous.map_or(ClipMenuTrailing::None, |blocker| {
                                ClipMenuTrailing::Hint(blocker.hint())
                            }),
                            merge_previous.is_none(),
                            false,
                        )
                        .when(merge_previous.is_none(), |this| {
                            this.on_click(cx.listener(move |this, _, window, cx| {
                                this.merge_clip(
                                    index,
                                    edits::ClipMergeDirection::Previous,
                                    window,
                                    cx,
                                );
                            }))
                        }),
                    )
                    .child(
                        clip_menu_row(
                            &theme,
                            "clip-menu-merge-next",
                            "icons/arrow-right-to-line.svg",
                            tr::editor::window::clip_menu::merge_next(),
                            merge_next.map_or(ClipMenuTrailing::None, |blocker| {
                                ClipMenuTrailing::Hint(blocker.hint())
                            }),
                            merge_next.is_none(),
                            false,
                        )
                        .when(merge_next.is_none(), |this| {
                            this.on_click(cx.listener(move |this, _, window, cx| {
                                this.merge_clip(index, edits::ClipMergeDirection::Next, window, cx);
                            }))
                        }),
                    )
                    .child(match rename_input {
                        Some(input) => div()
                            .px(px(4.))
                            .py(px(2.))
                            .child(
                                ui::TextInput::plain(&theme, "clip-menu-rename", &input)
                                    .text_size(px(12.)),
                            )
                            .into_any_element(),
                        None => clip_menu_row(
                            &theme,
                            "clip-menu-rename-row",
                            "icons/pencil.svg",
                            tr::editor::window::clip_menu::rename(),
                            ClipMenuTrailing::None,
                            true,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_clip_rename(index, window, cx);
                        }))
                        .into_any_element(),
                    }),
            )
            .child(divider())
            .child(
                clip_menu_row(
                    &theme,
                    "clip-menu-delete",
                    "icons/trash.svg",
                    tr::editor::window::clip_menu::delete(),
                    ClipMenuTrailing::Gated(
                        &["backspace"],
                        tr::editor::window::clip_menu::delete_only_clip(),
                    ),
                    can_delete,
                    true,
                )
                .when(can_delete, |this| {
                    this.on_click(cx.listener(move |this, _, window, cx| {
                        this.clip_speed = None;
                        this.delete_clip(index, window, cx);
                        cx.notify();
                    }))
                }),
            );

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("clip-speed-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clip_speed = None;
                            cx.notify();
                        })),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn render_add_track_popover(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.add_track?;
        let theme = self.theme;
        let scene_available = self.scene_available();
        let hint: SharedString = match menu.hovered {
            None => tr::editor::window::add_track::hint().into(),
            Some(kind) => {
                if kind == TrackKind::Scene && !scene_available {
                    kind.picker_unavailable().into()
                } else if kind == TrackKind::ThreeD && self.tracks.is_active(kind) {
                    // The 3D tile only shows and hides the lane; the shots on
                    // it survive either way.
                    tr::editor::window::add_track::hide_3d().into()
                } else if !kind.supports_multiple() && self.tracks.is_active(kind) {
                    kind.picker_remove().into()
                } else {
                    kind.picker_description().into()
                }
            }
        };
        let generation = menu.generation;
        let left = f32::from(menu.left);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("add-track-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.add_track = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("add-track-tray")
                        .absolute()
                        .left(menu.left)
                        .bottom(menu.bottom)
                        .occlude()
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme.editor.pop_line())
                        .bg(theme.editor.pop_bg())
                        .shadow(theme.editor.pop_shadow())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div().flex().flex_row().gap(px(4.)).p(px(6.)).children(
                                ADD_TRACK_OPTIONS.iter().copied().enumerate().map(
                                    |(index, kind)| {
                                        self.render_add_track_tile(
                                            index,
                                            kind,
                                            generation,
                                            scene_available,
                                            cx,
                                        )
                                    },
                                ),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(30.))
                                .px(px(12.))
                                .border_t_1()
                                .border_color(Hsla::from(theme.editor.line))
                                .text_size(px(11.))
                                .text_color(Hsla::from(theme.editor.text_2))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(hint),
                        )
                        .with_animation(
                            ("add-track-tray", generation),
                            Animation::new(ADD_TRACK_TRAY_ANIMATION),
                            move |tray, delta| {
                                let progress = add_track_tray_progress(delta);
                                tray.opacity(progress)
                                    .left(px(left - ADD_TRACK_TRAY_SLIDE * (1. - progress)))
                            },
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_add_track_tile(
        &self,
        index: usize,
        kind: TrackKind,
        generation: usize,
        scene_available: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let available = kind != TrackKind::Scene || scene_available;
        let active = !kind.supports_multiple() && self.tracks.is_active(kind);
        let count = if kind.supports_multiple() {
            self.tracks.count(kind)
        } else {
            0
        };
        let color = kind.color();
        let group = SharedString::from(format!("add-track-tile-{kind:?}"));
        let badge = |this: gpui::Div| {
            this.absolute()
                .top(px(-4.))
                .right(px(-4.))
                .flex()
                .items_center()
                .justify_center()
                .h(px(14.))
                .min_w(px(14.))
                .rounded_full()
                .border_2()
                .border_color(Hsla::from(theme.editor.card))
        };
        div()
            .id(SharedString::from(format!("add-track-{kind:?}")))
            .group(group.clone())
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .w(px(64.))
            .flex_none()
            .pt(px(8.))
            .pb(px(6.))
            .rounded(px(8.))
            .when(!available, |this| this.opacity(0.45))
            .when(available, |this| {
                this.cursor_pointer()
                    .hover(|this| this.bg(Hsla::from(theme.editor.ctl)))
                    .active(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
            })
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded(px(8.))
                            .bg(if available {
                                timeline::tile_bg(&theme, color)
                            } else {
                                Hsla::from(theme.editor.ctl)
                            })
                            .child(svg().path(kind.icon()).size(px(14.)).text_color(
                                if available {
                                    timeline::tile_fg(&theme, color)
                                } else {
                                    Hsla::from(theme.editor.text_3)
                                },
                            )),
                    )
                    .when(active, |this| {
                        this.child(
                            badge(div())
                                .w(px(14.))
                                .bg(Hsla::from(theme.editor.accent_fill))
                                .child(
                                    svg()
                                        .path("icons/check.svg")
                                        .size(px(8.))
                                        .text_color(gpui::white()),
                                ),
                        )
                    })
                    .when(count > 0, |this| {
                        this.child(
                            badge(div())
                                .px(px(4.))
                                .bg(Hsla::from(theme.editor.text_1))
                                .text_size(px(9.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Hsla::from(theme.editor.card))
                                .child(format!("{count}")),
                        )
                    }),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Hsla::from(if available {
                        theme.editor.text_2
                    } else {
                        theme.editor.text_3
                    }))
                    .when(available, |this| {
                        this.group_hover(group, |this| {
                            this.text_color(Hsla::from(theme.editor.text_1))
                        })
                    })
                    .child(kind.picker_label()),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let Some(menu) = this.add_track.as_mut() else {
                    return;
                };
                let next = if *hovered {
                    Some(kind)
                } else if menu.hovered == Some(kind) {
                    None
                } else {
                    menu.hovered
                };
                if menu.hovered != next {
                    menu.hovered = next;
                    cx.notify();
                }
            }))
            .when(available, |this| {
                this.on_click(cx.listener(move |this, _, window, cx| {
                    this.add_track = None;
                    if kind.supports_multiple() {
                        this.add_track_kind(kind, window, cx);
                    } else {
                        this.toggle_track(kind, !this.tracks.is_active(kind), window, cx);
                    }
                }))
            })
            .with_animation(
                ("add-track-tile", generation * 32 + index),
                Animation::new(ADD_TRACK_TRAY_ANIMATION),
                move |tile, delta| {
                    let progress = add_track_tile_progress(delta, index);
                    tile.opacity(progress.clamp(0., 1.))
                        .left(px(-ADD_TRACK_TILE_SLIDE * (1. - progress)))
                },
            )
            .into_any_element()
    }

    /// `PresetsDropdown.tsx`'s menu: `w-72 max-h-56` on the dropdown palette
    /// (`rounded-xl border-gray-3 bg-gray-1 shadow-s`), a scrollable row list,
    /// and a bordered footer with "Create new preset". Each row applies on
    /// click; its gear opens the five-item submenu.
    fn render_presets_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.presets_menu.as_ref()?;
        let theme = self.theme;
        let store = &menu.store;
        let submenu = menu.submenu;

        let mut rows: Vec<gpui::AnyElement> = vec![self.render_preset_row(
            PresetRow::Default,
            tr::editor::window::presets::default().into(),
            store.default.is_none(),
            cx,
        )];
        if store.presets.is_empty() {
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(32.))
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(tr::editor::window::presets::none_saved())
                    .into_any_element(),
            );
        } else {
            rows.extend(store.presets.iter().enumerate().map(|(index, entry)| {
                self.render_preset_row(
                    PresetRow::Saved(index),
                    SharedString::from(entry.name.clone()),
                    store.default == Some(index),
                    cx,
                )
            }));
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("presets-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.end_look_preview(cx);
                            this.presets_menu = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .absolute()
                        .left(menu.origin.x)
                        .top(menu.origin.y)
                        .w(px(PRESETS_MENU_WIDTH))
                        .occlude()
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme.editor.pop_line())
                        .bg(theme.editor.pop_bg())
                        .shadow(theme.editor.pop_shadow())
                        .overflow_hidden()
                        .child(self.render_looks_gallery(menu, cx))
                        .child(
                            div()
                                .px(px(14.))
                                .pt(px(4.))
                                .text_size(px(12.))
                                .text_color(Hsla::from(theme.editor.text_2))
                                .child(tr::editor::window::looks::saved()),
                        )
                        .child(
                            div()
                                .id("presets-list")
                                .flex()
                                .flex_col()
                                .max_h(px(224.))
                                .min_h_0()
                                .p(px(6.))
                                .gap(px(2.))
                                .overflow_y_scroll()
                                .track_scroll(&menu.scroll)
                                .children(rows),
                        )
                        .child(
                            div()
                                .p(px(6.))
                                .border_t_1()
                                .border_color(Hsla::from(theme.editor.line))
                                .child(
                                    div()
                                        .id("preset-create")
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.))
                                        .h(px(40.))
                                        .px(px(8.))
                                        .rounded(px(8.))
                                        .cursor_pointer()
                                        .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
                                        .text_size(px(14.))
                                        .text_color(Hsla::from(theme.editor.text_1))
                                        .child(
                                            div()
                                                .flex_1()
                                                .child(tr::editor::window::presets::create_new()),
                                        )
                                        .child(
                                            svg()
                                                .path("icons/circle-plus.svg")
                                                .size(px(16.))
                                                .text_color(Hsla::from(theme.editor.text_2)),
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_preset_dialog(
                                                PresetDialog::Create { default: false },
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                )
                .children(submenu.map(|(row, at)| self.render_preset_submenu(row, at, cx)))
                .into_any_element(),
        )
    }

    /// One menu row: the name, the "Default" badge when it is what new
    /// recordings get, and the gear that opens the row's submenu. Clicking the
    /// row applies it.
    fn render_preset_row(
        &self,
        row: PresetRow,
        name: SharedString,
        is_default: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let key = match row {
            PresetRow::Default => "builtin".to_string(),
            PresetRow::Saved(index) => index.to_string(),
        };
        div()
            .id(SharedString::from(format!("preset-{key}")))
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .gap(px(8.))
            .h(px(40.))
            .px(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .text_color(Hsla::from(theme.editor.text_1))
                    .child(name),
            )
            .when(is_default, |this| {
                this.child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded_full()
                        .flex_none()
                        .text_size(px(11.))
                        .bg(Hsla::from(theme.editor.ctl))
                        .text_color(Hsla::from(theme.editor.text_2))
                        .child(tr::editor::window::presets::default_badge()),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("preset-gear-{key}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .rounded(px(6.))
                    .flex_none()
                    .cursor_pointer()
                    .hover(|this| this.bg(Hsla::from(theme.editor.ctl_active)))
                    .child(
                        svg()
                            .path("icons/gear.svg")
                            .size(px(16.))
                            .text_color(Hsla::from(theme.editor.text_2)),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            cx.stop_propagation();
                            let viewport = window.viewport_size();
                            if let Some(menu) = this.presets_menu.as_mut() {
                                menu.submenu = match menu.submenu {
                                    Some((open, _)) if open == row => None,
                                    _ => Some((
                                        row,
                                        preset_submenu_origin(
                                            menu.origin,
                                            event.position(),
                                            viewport,
                                        ),
                                    )),
                                };
                            }
                            cx.notify();
                        }),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| match row {
                PresetRow::Default => this.apply_default_preset(window, cx),
                PresetRow::Saved(index) => this.apply_preset_at(index, window, cx),
            }))
            .into_any_element()
    }

    /// The per-preset submenu (`w-52`): Apply, Save settings to preset, Set
    /// as default, Rename, Delete.
    fn render_preset_submenu(
        &self,
        row: PresetRow,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let menu_row = |id: SharedString, label: &'static str, danger: bool| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .h(px(32.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |this| this.bg(Hsla::from(theme.editor.ctl_hover)))
                .text_size(px(13.))
                .text_color(if danger {
                    Hsla::from(theme.red_9)
                } else {
                    Hsla::from(theme.editor.text_1)
                })
                .child(label)
        };

        div()
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(px(PRESET_SUBMENU_WIDTH))
            .occlude()
            .flex()
            .flex_col()
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.editor.pop_line())
            .bg(theme.editor.pop_bg())
            .shadow(theme.editor.pop_shadow())
            .child(
                menu_row(
                    "preset-apply".into(),
                    tr::editor::window::presets::apply(),
                    false,
                )
                .on_click(cx.listener(move |this, _, window, cx| match row {
                    PresetRow::Default => this.apply_default_preset(window, cx),
                    PresetRow::Saved(index) => this.apply_preset_at(index, window, cx),
                })),
            )
            .when(row == PresetRow::Default, |this| {
                this.child(
                    menu_row(
                        "preset-clear-default".into(),
                        tr::editor::window::presets::set_default(),
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.mutate_presets(cx, |store| store.clear_default());
                    })),
                )
            })
            .when_some(
                match row {
                    PresetRow::Saved(index) => Some(index),
                    PresetRow::Default => None,
                },
                |this, index| {
                    this.child(
                        menu_row(
                            "preset-save".into(),
                            tr::editor::window::presets::save_settings(),
                            false,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                let config = crate::presets::preset_config(&this.project);
                                this.mutate_presets(cx, |store| store.save_to(index, config));
                            },
                        )),
                    )
                    .child(
                        menu_row(
                            "preset-default".into(),
                            tr::editor::window::presets::set_default(),
                            false,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.mutate_presets(cx, |store| store.set_default(index));
                            },
                        )),
                    )
                    .child(
                        menu_row(
                            "preset-rename".into(),
                            tr::editor::window::presets::rename(),
                            false,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_preset_dialog(PresetDialog::Rename { index }, window, cx);
                            },
                        )),
                    )
                    .child(
                        menu_row(
                            "preset-delete".into(),
                            tr::editor::window::presets::delete(),
                            true,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_preset_dialog(PresetDialog::Delete { index }, window, cx);
                            },
                        )),
                    )
                },
            )
            .into_any_element()
    }

    /// The three preset dialogs, centred over a dimmed backdrop like the
    /// Solid `Dialog.Root`s in `Editor.tsx`.
    fn render_preset_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let dialog = self.preset_dialog?;
        let theme = self.theme;

        self.preset_name_input.update(cx, |input, _| {
            input.set_placeholder(tr::editor::window::presets::name_placeholder())
        });
        let style_parts = match dialog {
            PresetDialog::Style(style) => Some(self.style_dialog_parts(style, cx)),
            _ => None,
        };
        let (title, primary, danger) = match dialog {
            PresetDialog::Style(_) => style_parts
                .as_ref()
                .map(|(title, primary, danger, _)| (*title, *primary, *danger))
                .unwrap_or_default(),
            PresetDialog::Create { .. } => (
                tr::editor::window::presets::create_title(),
                tr::editor::window::presets::create(),
                false,
            ),
            PresetDialog::Rename { .. } => (
                tr::editor::window::presets::rename_title(),
                tr::editor::window::presets::rename(),
                false,
            ),
            PresetDialog::Delete { .. } => (
                tr::editor::window::presets::delete_title(),
                tr::editor::window::presets::delete(),
                true,
            ),
        };

        let body: gpui::AnyElement = match dialog {
            PresetDialog::Style(_) => style_parts
                .map(|(_, _, _, body)| body)
                .unwrap_or_else(|| div().into_any_element()),
            PresetDialog::Delete { index } => div()
                .text_size(px(14.))
                .text_color(Hsla::from(theme.editor.text_2))
                .child(SharedString::from(
                    tr::editor::window::presets::delete_confirm(
                        crate::presets::PresetsStore::load()
                            .presets
                            .get(index)
                            .map(|entry| entry.name.clone())
                            .unwrap_or_default(),
                    ),
                ))
                .into_any_element(),
            PresetDialog::Create { default } => div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    ui::TextInput::plain(&theme, "preset-name", &self.preset_name_input)
                        .padding_x(px(12.))
                        .height(px(36.))
                        .radius(px(8.))
                        .text_size(px(14.)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(Hsla::from(theme.editor.text_1))
                                .child(tr::editor::window::presets::set_default()),
                        )
                        .child(
                            ui::Toggle::plain(&theme, "preset-default", default)
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.preset_dialog =
                                        Some(PresetDialog::Create { default: !default });
                                    cx.notify();
                                }))
                                .into_any_element(),
                        ),
                )
                .into_any_element(),
            PresetDialog::Rename { .. } => div()
                .child(
                    ui::TextInput::plain(&theme, "preset-name", &self.preset_name_input)
                        .padding_x(px(12.))
                        .height(px(36.))
                        .radius(px(8.))
                        .text_size(px(14.)),
                )
                .into_any_element(),
        };

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("preset-dialog-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::hsla(0., 0., 0., 0.5))
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.preset_dialog = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .debug_selector(|| "preset-dialog".into())
                        .occlude()
                        .w(px(400.))
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme.editor.pop_line())
                        .bg(theme.editor.pop_bg())
                        .shadow(theme.editor.pop_shadow())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .border_b_1()
                                .border_color(Hsla::from(theme.editor.line))
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Hsla::from(theme.editor.text_1))
                                .child(title),
                        )
                        .child(div().p(px(16.)).child(body))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .px(px(16.))
                                .pb(px(16.))
                                .child(
                                    ui::Button::editor(
                                        &theme,
                                        "preset-cancel",
                                        ui::ButtonVariant::Gray,
                                        ui::ButtonSize::Md,
                                    )
                                    .label(tr::common::cancel())
                                    .on_click(cx.listener(
                                        |this, _, _window, cx| {
                                            this.preset_dialog = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    ui::Button::editor(
                                        &theme,
                                        "preset-confirm",
                                        if danger {
                                            ui::ButtonVariant::Destructive
                                        } else {
                                            ui::ButtonVariant::Blue
                                        },
                                        ui::ButtonSize::Md,
                                    )
                                    .label(primary)
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.commit_preset_dialog(window, cx);
                                        },
                                    )),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The style scope copies the whole project, so it is entered only when
    /// the menu is open: this runs on every redraw, including playback.
    fn render_scoped_sidebar_menu(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.sidebar.menu.as_ref()?;
        self.with_style_controls(|this| this.render_sidebar_menu(cx))
    }

    /// As `render_scoped_sidebar_menu`, for the colour picker.
    fn render_scoped_color_picker(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.sidebar.color_picker.as_ref()?;
        self.with_style_controls(|this| this.render_color_picker_popover(cx))
    }

    /// The colour picker popover: backdrop for click-away, the panel itself,
    /// and -- while a thumb is being dragged -- a window-wide capture layer,
    /// because gpui has no pointer capture and the drag would die the moment
    /// the pointer left the 240px field.
    fn render_color_picker_popover(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let snapshot = self.sidebar.color_picker?;
        let theme = self.theme;
        let dragging = self.sidebar.color_drag.is_some();

        let hex_field = ui::TextInput::plain(&theme, "picker-hex", &self.picker_hex)
            .width(px(96.))
            .padding_x(px(6.))
            .padding_y(px(6.))
            .height(px(30.))
            .radius(px(8.))
            .bg(Hsla::from(theme.editor.card))
            .border(Hsla::from(theme.editor.line_strong))
            .text_size(px(13.))
            .text_color(Hsla::from(theme.editor.text_1))
            .into_any_element();

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("color-picker-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.close_color_picker(cx);
                        })),
                )
                .child(
                    ui::ColorPicker::new(&theme, snapshot)
                        .hex_field(hex_field)
                        .on_sv_down(cx.listener(
                            |this, event: &gpui::MouseDownEvent, window, cx| {
                                this.sidebar.color_drag =
                                    Some(crate::editor_sidebar::ColorPickerDrag::Field);
                                this.picker_pointer(event.position, window, cx);
                            },
                        ))
                        .on_hue_down(cx.listener(
                            |this, event: &gpui::MouseDownEvent, window, cx| {
                                this.sidebar.color_drag =
                                    Some(crate::editor_sidebar::ColorPickerDrag::Hue);
                                this.picker_pointer(event.position, window, cx);
                            },
                        )),
                )
                .children(dragging.then(|| {
                    ui::Slider::drag_layer(
                        "color-picker-drag",
                        cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            this.picker_pointer(event.position, window, cx);
                        }),
                        cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                            this.sidebar.color_drag = None;
                            cx.notify();
                        }),
                    )
                }))
                .into_any_element(),
        )
    }

    /// The header row: title block on the left, action cluster on the right.
    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let name_focused = self.name_input.read(cx).focus_handle().is_focused(window);
        let overlay = overlay_side_panel(window.viewport_size().width.into());
        let client_caption = ui::needs_client_caption_controls(window);
        let compact = compact_header_controls(
            f32::from(window.viewport_size().width),
            client_caption,
            true,
        );
        let drag_area = |area: gpui::Div| {
            area.flex_1()
                .h_full()
                .when(cfg!(target_os = "windows"), |area| {
                    area.occlude()
                        .window_control_area(gpui::WindowControlArea::Drag)
                })
                .when(cfg!(target_os = "macos"), |area| {
                    area.on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        } else {
                            window.start_window_move();
                        }
                    })
                })
                .when(cfg!(target_os = "linux"), |area| {
                    ui::attach_client_titlebar_drag(area, true)
                })
        };

        let header = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .gap(px(6.))
            .px(px(10.))
            .when(compact, |header| header.px(px(6.)))
            .when(client_caption, |header| header.pr_0())
            .when(cfg!(target_os = "windows"), |header| {
                header.window_control_area(gpui::WindowControlArea::Drag)
            })
            .when(cfg!(target_os = "macos"), |header| {
                header.child(div().h_full().w(px(82.)).flex_none())
            })
            // The name field plus its literal `.cap` suffix, editable. The
            // Solid version is an `<input>` overlaying a measuring `<span>`;
            // here the field paints its own text, so the span is not needed and
            // the width cap sits on the field itself.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_w_0()
                    .flex_shrink(1.)
                    .when(cfg!(target_os = "windows"), |group| group.occlude())
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px(TITLE_MAX_WIDTH))
                            .overflow_hidden()
                            .border_b_1()
                            .border_color(if name_focused {
                                Hsla::from(theme.editor.line_strong)
                            } else {
                                gpui::transparent_black()
                            })
                            .map(|field| {
                                if crate::streaming_mode::enabled() {
                                    let name = self.name_input.read(cx).text().to_string();
                                    field.child(
                                        div()
                                            .id("editor-name-hidden")
                                            .px(px(1.))
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(Hsla::from(theme.editor.text_1))
                                            .child(
                                                crate::streaming_mode::title(
                                                    crate::streaming_mode::TitleKind::Recording,
                                                    &name,
                                                )
                                                .into_owned(),
                                            )
                                            .tooltip(move |_, cx| {
                                                ui::Tooltip::new(
                                                    &theme,
                                                    tr::streaming_mode::rename_blocked(),
                                                )
                                                .view(cx)
                                            }),
                                    )
                                } else {
                                    field.child(
                                        ui::TextInput::bare(
                                            &theme,
                                            "editor-name",
                                            &self.name_input,
                                        )
                                        .fit_content()
                                        .padding_x(px(1.))
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(Hsla::from(theme.editor.text_1)),
                                    )
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.editor.text_3))
                            .child(".cap"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .flex_none()
                    .when(cfg!(target_os = "windows"), |group| group.occlude())
                    .child(
                        ui::EditorButton::plain(&theme, "open-recording-bundle")
                            .left_icon("icons/folder.svg")
                            .tooltip(&theme, tr::editor::window::header::open_bundle())
                            .disabled(!self.visual_ready())
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.open_recording_bundle(cx);
                            })),
                    )
                    .child(
                        ui::EditorButton::plain(&theme, "delete-recording")
                            .left_icon("icons/trash.svg")
                            .tooltip(&theme, tr::editor::window::header::delete_recording())
                            .disabled(!self.visual_ready())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.delete_recording(window, cx);
                            })),
                    ),
            )
            .child(drag_area(div()))
            // The right cluster.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .flex_none()
                    .when(cfg!(target_os = "windows"), |group| group.occlude())
                    .when(overlay && !self.blank_start_shown(), |group| {
                        group.child(
                            ui::EditorButton::plain(&theme, "editor-toggle-side-panel")
                                .left_icon("icons/panel-right.svg")
                                .tooltip(&theme, tr::documents::toolbar::toggle_sidebar())
                                .pressed(self.panel_overlay_open)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.panel_overlay_open = !this.panel_overlay_open;
                                    this.focus_root(window, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(self.history_button("editor-undo", "icons/undo.svg", true, cx))
                    .child(self.history_button("editor-redo", "icons/redo.svg", false, cx))
                    .child(self.header_divider())
                    .child(
                        ui::EditorButton::plain(&theme, "presets")
                            .left_icon("icons/sliders-horizontal.svg")
                            .when(!compact, |button| {
                                button.label(tr::editor::window::header::presets())
                            })
                            .tooltip(&theme, tr::editor::window::header::presets())
                            .disabled(!self.project_ready())
                            .right_icon("icons/chevron-down.svg")
                            .pressed(self.presets_menu.is_some())
                            .on_open(cx.listener(|this, bounds: &Bounds<Pixels>, window, cx| {
                                this.open_presets_menu(bounds.bottom_left(), window, cx);
                            })),
                    )
                    .child(div().w(px(6.)).flex_none())
                    .when(self.sharing.is_some(), |group| {
                        group.child(self.render_reupload_button(cx))
                    })
                    .child(self.render_export_button(cx))
                    .relative()
                    .children((!self.visual_ready()).then(|| {
                        div()
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    })),
            );

        let header = header.when(client_caption, |header| {
            header.child(ui::windows_caption_controls(
                theme,
                window.is_window_active(),
                window.is_maximized(),
                true,
                true,
            ))
        });

        header
    }

    /// The 1px x 16px rule between the history pair and the action cluster.
    fn header_divider(&self) -> impl IntoElement {
        div()
            .w(px(1.))
            .h(px(16.))
            .mx(px(6.))
            .flex_none()
            .bg(Hsla::from(self.theme.editor.line_strong))
    }

    /// The Export button: the one primary control in the editor, a vertical
    /// `accent-2 -> accent` gradient with a 1px top highlight.
    fn render_export_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.theme.editor;
        // A blank slate has nothing in it to export yet.
        let exportable = self.project_ready() && !self.blank_start_shown();
        let gradient = |top: gpui::Rgba, bottom: gpui::Rgba| {
            gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(top, 0.),
                gpui::linear_color_stop(bottom, 1.),
            )
        };
        div()
            .id("editor-export")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .pl(px(12.))
            .pr(px(14.))
            .h(px(30.))
            .flex_none()
            .overflow_hidden()
            .rounded(px(8.))
            .when(exportable, |button| button.cursor_pointer())
            .when(!exportable, |button| button.opacity(0.5))
            .bg(gradient(editor.accent_fill_2, editor.accent_fill))
            // Hover deepens rather than lightens, so the white label keeps
            // its contrast in every state.
            .hover(move |style| {
                style.bg(gradient(
                    crate::theme::mix(editor.accent_fill_2, gpui::rgb(0x000000), 0.08),
                    crate::theme::mix(editor.accent_fill, gpui::rgb(0x000000), 0.08),
                ))
            })
            .active(move |style| {
                style.bg(gradient(
                    crate::theme::mix(editor.accent_fill_2, gpui::rgb(0x000000), 0.16),
                    crate::theme::mix(editor.accent_fill, gpui::rgb(0x000000), 0.16),
                ))
            })
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(gpui::white())
            // The lit top edge is an inset shadow, so it follows the rounded
            // corners instead of running past them.
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 1., 0.22),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            }])
            .child(
                svg()
                    .path("icons/upload-arrow.svg")
                    .size(px(15.))
                    .flex_shrink_0()
                    .text_color(gpui::white()),
            )
            .child(tr::editor::window::header::export())
            .when(exportable, |button| {
                button.on_click(cx.listener(|this, _, window, cx| {
                    if this.project_ready() && !this.blank_start_shown() {
                        this.open_export(window, cx);
                    }
                }))
            })
    }

    // -- Player --------------------------------------------------------------

    /// `PlayerContent`: one surface -- the actions toolbar, the stage, and the
    /// transport, with no rule between them.
    fn render_player(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel_bounds = self.player_panel_bounds.clone();
        let player = div().relative().flex().flex_col().flex_1().min_h_0().child(
            gpui::canvas(
                move |bounds, _, _| panel_bounds.set(Some(bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        // A new blank project is a blank slate until something is added:
        // nothing plays and there is no frame to show yet.
        if self.blank_start_shown() && self.project_ready() {
            return player
                .children(self.render_blank_start_layer(cx))
                .children(self.render_notice());
        }
        player
            .child(if let Some(tool) = self.quick_tool {
                self.render_tool_hint(tool, cx)
            } else {
                self.toolbar
                    .clone()
                    .cached(
                        StyleRefinement::default()
                            .w_full()
                            .h(px(PLAYER_TOOLBAR_HEIGHT)),
                    )
                    .into_any_element()
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .children(self.render_quick_tools(cx))
                    .child(self.render_preview_canvas(cx)),
            )
            .child(
                self.transport_controls
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(px(PLAYER_BAR_HEIGHT))),
            )
            .children(self.render_blank_start_layer(cx))
            .children(self.render_notice())
    }

    /// The transient line, floating over the bottom of the player card.
    fn render_notice(&self) -> Option<gpui::AnyElement> {
        let notice = self.notice.as_ref()?;
        let theme = self.theme;
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(PLAYER_BAR_HEIGHT + 10.))
                .flex()
                .flex_row()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .h(px(30.))
                        .rounded(px(9.))
                        .bg(Hsla::from(theme.editor.card_2))
                        .border_1()
                        .border_color(Hsla::from(theme.editor.line_strong))
                        .shadow(theme.editor.pop_shadow())
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Hsla::from(theme.editor.text_1))
                        .child(
                            svg()
                                .path("icons/info.svg")
                                .size(px(13.))
                                .flex_none()
                                .text_color(Hsla::from(theme.editor.text_3)),
                        )
                        .child(notice.message.clone()),
                )
                .into_any_element(),
        )
    }

    fn render_preparing_sidebar(&self, animated: bool) -> gpui::AnyElement {
        let theme = self.theme;
        // The panel card around it is the root's; this is only its body.
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(10.))
                    .h(px(SIDEBAR_TAB_BAR_HEIGHT))
                    .flex_none()
                    .children(
                        crate::editor_sidebar::SidebarTab::ALL
                            .into_iter()
                            .map(|tab| {
                                div()
                                    .size(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(0.45)
                                    .child(
                                        svg()
                                            .path(tab.icon())
                                            .size(px(15.))
                                            .text_color(Hsla::from(theme.editor.text_2)),
                                    )
                            }),
                    ),
            )
            .child(loading::sidebar(&theme, animated))
            .into_any_element()
    }

    /// The player's top row: the stage's own triggers on the left, the
    /// preview-resolution control on the right.
    fn render_player_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let narrow = self.player_width(f32::from(window.viewport_size().width)) < 820.;
        div()
            .id("editor-preview-toolbar")
            .w_full()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(12.))
            .flex_none()
            .overflow_x_scroll()
            .child(self.render_player_actions(narrow, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap(px(8.))
                    .child(self.render_preview_enhance(!narrow, cx))
                    .child(self.header_divider())
                    // The quality picker and its name, one group with one
                    // tooltip, so the name reads as the picker's and not as
                    // part of Enhance beside it.
                    .child(
                        div()
                            .id("preview-quality-group")
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .gap(px(8.))
                            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                            .tooltip(move |_, cx| {
                                ui::Tooltip::new(&theme, tr::editor::window::preview::tooltip())
                                    .view(cx)
                            })
                            .when(!narrow, |group| {
                                group.child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(Hsla::from(theme.editor.text_2))
                                        .child(tr::editor::window::preview::label()),
                                )
                            })
                            .child(self.render_preview_quality(cx)),
                    ),
            )
    }

    /// The toolbar's left cluster.
    fn render_player_actions(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .flex_none()
            .child(
                ui::EditorButton::plain(&theme, "aspect-ratio")
                    .text(&theme)
                    .left_icon("icons/layout.svg")
                    .when(!narrow, |button| {
                        button.label(Self::aspect_ratio_label(
                            self.preparing_seed
                                .as_ref()
                                .map_or(&self.project, |seed| &seed.project)
                                .aspect_ratio
                                .as_ref(),
                        ))
                    })
                    .tooltip(&theme, tr::editor::window::aspect::tooltip())
                    .disabled(!self.project_ready())
                    .pressed(
                        self.toolbar_menu
                            .as_ref()
                            .is_some_and(|menu| menu.kind == ToolbarMenu::AspectRatio),
                    )
                    .on_open(cx.listener(|this, bounds: &Bounds<Pixels>, window, cx| {
                        this.open_toolbar_menu(ToolbarMenu::AspectRatio, *bounds, window, cx);
                    })),
            )
            // `EditorButton tooltipText="Crop Video"` (`Player.tsx:293-299`)
            // -> `cropDialogHandler`.
            .child(
                ui::EditorButton::plain(&theme, "crop")
                    .text(&theme)
                    .left_icon("icons/crop.svg")
                    .when(!narrow, |button| button.label(tr::editor::window::crop()))
                    .tooltip(&theme, tr::editor::window::crop_tooltip())
                    .disabled(!self.project_ready())
                    .pressed(self.crop.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_crop(window, cx);
                    })),
            )
            .child(self.render_frame_button(narrow, cx))
            .child(self.render_shape_tool_button(narrow, cx))
            .child(self.render_frame_image_button(narrow, cx))
    }

    /// The preview-resolution control: a segmented `Full | Half | Quarter`.
    fn render_preview_quality(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let editor = theme.editor;
        let qualities: Vec<crate::store::EditorPreviewQuality> =
            crate::store::EditorPreviewQuality::ALL
                .iter()
                .rev()
                .copied()
                .collect();
        let selected_bg = editor.pill_fill();
        div()
            .id("preview-quality")
            .flex()
            .flex_row()
            .flex_none()
            .p(px(2.))
            .rounded(px(9.))
            .bg(Hsla::from(editor.ctl))
            .shadow(editor.trough_ring())
            .children(qualities.iter().enumerate().map(|(index, quality)| {
                let quality = *quality;
                let selected = quality == self.preview_quality;
                div()
                    .id(gpui::ElementId::NamedInteger(
                        "preview-quality-item".into(),
                        index as u64,
                    ))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(24.))
                    .min_w(px(24.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .map(|this| {
                        if selected {
                            this.bg(selected_bg)
                                .shadow(editor.pill_shadow())
                                .text_color(Hsla::from(editor.text_1))
                        } else {
                            this.text_color(Hsla::from(editor.text_2))
                                .cursor_pointer()
                                .hover(|style| style.bg(Hsla::from(editor.ctl_hover)))
                        }
                    })
                    .child(match quality {
                        crate::store::EditorPreviewQuality::Quarter => {
                            tr::editor::window::preview::quarter()
                        }
                        crate::store::EditorPreviewQuality::Half => {
                            tr::editor::window::preview::half()
                        }
                        crate::store::EditorPreviewQuality::Full => {
                            tr::editor::window::preview::full()
                        }
                    })
                    .when(self.project_ready(), |button| {
                        button.on_click(cx.listener(move |this, _, _window, cx| {
                            this.set_preview_quality(quality, cx);
                        }))
                    })
            }))
    }

    /// `PreviewCanvas` (`Player.tsx:605-648`): the stage, with the frame
    /// centred inside it at its letterboxed size.
    ///
    /// On macOS the frame stays on the GPU end to end: the renderer blits into
    /// a BGRA IOSurface-backed CVPixelBuffer and gpui paints it directly via
    /// `paint_surface` -- the camera preview does the same through
    /// `paint_surface_fitted`. Elsewhere the picture arrives as a CPU
    /// `RenderedFrame`, gets un-padded and BGRA-swapped once, and goes through
    /// the sprite atlas.
    fn render_preview_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let audio_card =
            self.project_ready() && self.is_audio_only() && !self.audio_visuals_enabled();
        let overrun = self
            .voiceover_range()
            .is_some_and(|(_, end, _, _)| end > self.total);
        let body = match (&self.state, self.latest_frame.is_some()) {
            (LoadState::Failed(message), _) => self.render_error_state(message).into_any_element(),
            _ if overrun => {
                let frame_size = self.preview.read(cx).frame_size;
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let width = f32::from(bounds.size.width);
                        let height = f32::from(bounds.size.height);
                        let (w, h) = letterbox(
                            (
                                (width - 2. * STAGE_INSET).max(0.),
                                (height - 2. * STAGE_INSET).max(0.),
                            ),
                            frame_size,
                        );
                        let frame = gpui::Bounds::new(
                            bounds.origin + point(px((width - w) / 2.), px((height - h) / 2.)),
                            gpui::size(px(w), px(h)),
                        );
                        window.paint_quad(
                            gpui::fill(frame, gpui::black()).corner_radii(px(PREVIEW_RADIUS)),
                        );
                    },
                )
                .size_full()
                .into_any_element()
            }
            _ if audio_card => self.render_audio_card(cx),
            (_, true) => loading::reveal(
                "editor-preview-ready",
                self.preview
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
                loading::preview(&theme, false),
            ),
            (_, false) => loading::preview(&theme, true),
        };

        div()
            .debug_selector(|| "editor-preview-canvas".into())
            .min_w_0()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(Hsla::from(theme.editor.window))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left {
                    this.focus_root(window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_frame_image_menu_at(event.position, window, cx);
                }),
            )
            .child(body)
            // `CanvasElementsOverlay` + `SnapGuidesOverlay`
            // (`Player.tsx:636-643`), both mounted inside the letterbox
            // wrapper and only while a frame exists.
            .children(if overrun {
                None
            } else if self.project_ready() && !audio_card && self.quick_tool.is_some() {
                self.render_tool_overlay(cx)
            } else if self.project_ready() && !audio_card {
                self.render_canvas_overlay(cx)
            } else {
                None
            })
    }

    /// `EditorErrorScreen` -- what a bundle that will not open shows instead of
    /// the canvas.
    fn render_error_state(&self, message: &str) -> impl IntoElement {
        let theme = self.theme;
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(32.))
            .child(
                svg()
                    .path("icons/triangle-alert.svg")
                    .size(px(32.))
                    .text_color(Hsla::from(theme.red_9)),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Hsla::from(theme.editor.text_1))
                    .child(tr::editor::window::open::failed()),
            )
            .child(
                div()
                    .max_w(px(520.))
                    .text_size(px(13.))
                    .text_color(Hsla::from(theme.editor.text_2))
                    .child(SharedString::from(message.to_string())),
            )
            .child(
                div()
                    .max_w(px(520.))
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(SharedString::from(
                        crate::streaming_mode::text(&self.project_path.display().to_string())
                            .into_owned(),
                    )),
            )
    }

    /// One of the transport's two zoom glyphs. `factor` is the multiplier the
    /// source applies to `transform.zoom`, anchored on `playbackTime`.
    fn zoom_button(
        &self,
        id: &'static str,
        icon: &'static str,
        factor: f64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let (label, key) = if factor > 1. {
            (tr::editor::window::transport::zoom_out(), "-")
        } else {
            (tr::editor::window::transport::zoom_in(), "+")
        };
        let modifier = if cfg!(target_os = "macos") {
            "meta"
        } else {
            "ctrl"
        };
        div()
            .id(id)
            .group(SharedString::from(format!("{id}-group")))
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.))
            .flex_none()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
            .active(|this| this.bg(Hsla::from(theme.editor.ctl_active)))
            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
            .tooltip(move |_window, cx| {
                ui::Tooltip::new(&theme, label)
                    .keys([modifier, key])
                    .view(cx)
            })
            .child(
                svg()
                    .path(icon)
                    .size(px(16.))
                    .text_color(Hsla::from(theme.editor.text_2))
                    .group_hover(SharedString::from(format!("{id}-group")), move |style| {
                        style.text_color(Hsla::from(theme.editor.text_1))
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let origin = this.playhead;
                this.zoom_by(factor, origin, cx);
                window.refresh();
            }))
    }

    /// The zoom slider's pointer maths, shared by the press and the drag.
    fn apply_zoom_slider(
        &mut self,
        position: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(fraction) = ui::slider_value_at(&self.zoom_slider_track, position, 0., 1., 0.001)
        else {
            return;
        };
        let total = self.total_duration();
        let origin = self.playhead;
        self.view.transform.apply_slider(fraction, origin, total);
        self.note_transform("slider", Some(origin));
        cx.notify();
    }

    /// The player's transport bar: the clock on the left, the transport cluster
    /// centred across the row, split and zoom on the right.
    fn render_transport(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.transport_drawn.set(Some(self.transport_clock()));
        let theme = self.theme;
        let editor = theme.editor;
        let player_width = self.player_width(f32::from(window.viewport_size().width));
        let compact = player_width < 760.;
        let narrow = player_width < 620.;
        let total = self.total_duration();
        // `Math.max(editorState.previewTime ?? editorState.playbackTime, 0)`
        // (`Player.tsx:359-365`) -- the clock reads the *hover* time when there
        // is one, which is what makes it a readout for the ghost playhead.
        let current = self.view.preview_time.unwrap_or(self.playhead).max(0.0);
        let live = self.transport.is_some() || self.preparing_controls_ready();
        // `{!editorState.playing || isAtEnd() ? <IconCapPlay/> :
        // <IconCapPause/>}` (`Player.tsx:388-392`).
        let icon = if !self.playing || self.is_at_end() {
            "icons/play.svg"
        } else {
            "icons/pause.svg"
        };

        let skip = |id: &'static str, glyph: &'static str, handler: ui::ClickHandler| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .tab_index(0)
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .when(live, |this| {
                    this.cursor_pointer().hover(|style| style.opacity(0.7))
                })
                .child(
                    svg()
                        .path(glyph)
                        .size(px(14.))
                        .text_color(Hsla::from(editor.text_2)),
                )
                .on_click(handler)
        };

        div()
            .relative()
            .w_full()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(14.))
            .when(player_width < 540., |row| row.gap(px(4.)).px(px(6.)))
            .flex_none()
            .id("editor-transport-row")
            .overflow_x_scroll()
            // Wide, the clock and the right-hand buttons split the room either
            // side of the transport evenly, which keeps it centred; when the
            // buttons need more than their half, the transport moves over
            // rather than drawing under them.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .when(compact, |side| side.flex_none())
                    .when(!compact, |side| side.flex_1())
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_none()
                            .text_size(px(13.))
                            .when(narrow, |clock| clock.text_size(px(12.)))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(Hsla::from(editor.text_1))
                                    .child(timeline::format_time(current)),
                            )
                            .children((!narrow).then(|| {
                                div().text_color(Hsla::from(editor.text_3)).child(
                                    SharedString::from(format!(
                                        " / {}",
                                        if total > 0.0 {
                                            timeline::format_time(total)
                                        } else {
                                            "--:--".into()
                                        }
                                    )),
                                )
                            })),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(if player_width < 540. { 6. } else { 14. }))
                            .when(!live, |this| this.opacity(0.5))
                            .when(!narrow, |this| {
                                this.child(div().w(px(PREVIEW_SPEED_BUTTON_WIDTH)).flex_none())
                            })
                            .child(skip(
                                "transport-prev",
                                "icons/prev.svg",
                                Box::new(
                                    cx.listener(|this, _, _window, cx| this.jump_to_start(cx)),
                                ),
                            ))
                            .child(
                                div()
                                    .id("transport-play-tooltip")
                                    .flex()
                                    .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                                    .tooltip(move |_window, cx| {
                                        ui::Tooltip::new(
                                            &theme,
                                            tr::editor::window::transport::play_pause(),
                                        )
                                        .keys(["Space"])
                                        .view(cx)
                                    })
                                    .child(
                                        ui::IconButton::new("transport-play", icon)
                                            .size(px(32.))
                                            .icon_size(px(12.))
                                            .color(Hsla::from(editor.card))
                                            .filled(Hsla::from(editor.text_1), None)
                                            .disabled(!live)
                                            .hover_bg(Hsla::from(crate::theme::mix(
                                                editor.text_1,
                                                editor.card,
                                                0.15,
                                            )))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_play(window, cx);
                                            })),
                                    ),
                            )
                            .child(skip(
                                "transport-next",
                                "icons/next.svg",
                                Box::new(cx.listener(|this, _, _window, cx| this.jump_to_end(cx))),
                            ))
                            .child(self.render_preview_speed(cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .when(compact, |side| side.flex_none())
                    .when(!compact, |side| side.flex_1())
                    .gap(px(2.))
                    .justify_end()
                    .items_center()
                    .child(self.render_tool_switch(compact, cx))
                    .child(div().w(px(2.)))
                    .child(self.render_marker_list_button(compact, cx))
                    .child(self.header_divider())
                    // `IconCapZoomOut` -> `updateZoom(zoom * 1.1,
                    // playbackTime)`; `IconCapZoomIn` -> `zoom / 1.1`
                    // (`Player.tsx:432-449`).
                    .child(self.zoom_button("transport-zoom-out", "icons/zoom-out.svg", 1.1, cx))
                    .children((!compact).then(|| {
                        ui::Slider::new(
                            "timeline-zoom",
                            self.view.transform.slider_fraction(total),
                            self.zoom_slider_track.clone(),
                        )
                        .row_width(px(72.))
                        .row_height(px(20.))
                        .editor(&theme, px(12.), false)
                        .on_drag_start(cx.listener(
                            |this, event: &MouseDownEvent, window, cx| {
                                this.zoom_slider_drag = true;
                                this.apply_zoom_slider(event.position, window, cx);
                            },
                        ))
                    }))
                    .child(self.zoom_button("transport-zoom-in", "icons/zoom-in.svg", 1. / 1.1, cx))
                    .child(self.render_fit_button(cx)),
            )
    }

    fn render_preview_speed(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let editor = theme.editor;
        let enabled = self.visual_ready();
        let open = self
            .toolbar_menu
            .as_ref()
            .is_some_and(|menu| menu.kind == ToolbarMenu::PreviewSpeed);
        let changed = !self.preview_speed.is_normal();
        let accent = Hsla::from(editor.accent);
        let trigger = div()
            .id("transport-speed")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(PREVIEW_SPEED_BUTTON_WIDTH))
            .h(px(24.))
            .rounded(px(7.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .map(|this| {
                if changed {
                    this.bg(accent.opacity(if open { 0.22 } else { 0.14 }))
                        .text_color(Hsla::from(editor.accent_ink))
                } else if open {
                    this.bg(Hsla::from(editor.ctl_hover))
                        .text_color(Hsla::from(editor.text_1))
                } else {
                    this.text_color(Hsla::from(editor.text_2))
                }
            })
            .when(!enabled, |this| this.opacity(0.45))
            .when(enabled && !open, |this| {
                this.cursor_pointer().hover(move |style| {
                    if changed {
                        style.bg(accent.opacity(0.22))
                    } else {
                        style
                            .bg(Hsla::from(editor.ctl_hover))
                            .text_color(Hsla::from(editor.text_1))
                    }
                })
            })
            .when(!open, |this| {
                this.tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                    .tooltip(move |_window, cx| {
                        ui::Tooltip::new(&theme, tr::editor::window::transport::speed())
                            .keys(["<", ">"])
                            .view(cx)
                    })
            })
            .child(self.preview_speed.label());
        if enabled {
            ui::Menu::trigger(
                trigger,
                cx.listener(|this, bounds: &Bounds<Pixels>, window, cx| {
                    this.open_toolbar_menu(ToolbarMenu::PreviewSpeed, *bounds, window, cx);
                }),
            )
        } else {
            trigger
        }
    }

    // -- Timeline ------------------------------------------------------------

    fn render_timeline(
        &mut self,
        viewport_width: f32,
        _viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        self.timeline.waveform_paths.sweep();
        self.timeline_rows_key
            .set(Some(timeline_rows_key(self.view, self.timeline_merged(cx))));
        if !self.project_ready() {
            if self.saving_percent.is_none()
                && self
                    .preparing_presentation
                    .as_ref()
                    .and_then(|presentation| presentation.progress.total_duration)
                    .is_none()
            {
                return loading::timeline(&theme, !matches!(self.state, LoadState::Failed(_)));
            }
            return div()
                .size_full()
                .child(timeline::render_preparing_timeline(
                    &theme,
                    &self.timeline,
                    self.view,
                    viewport_width,
                    self.preparing_presentation
                        .as_ref()
                        .map(|presentation| &presentation.progress),
                    self.saving_percent,
                ))
                .when(self.preparing_controls_ready(), |timeline| {
                    timeline.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            let time = this.time_at(f32::from(event.position.x), viewport_width);
                            this.seek_to_time(time, cx);
                            cx.stop_propagation();
                        }),
                    )
                })
                .into_any_element();
        }
        if self.blank_start_shown() {
            return self.render_blank_timeline(viewport_width, cx);
        }
        let live = self.transport.is_some();

        // The card itself is the root shell's; this is its inside, at the
        // brief's `10px 12px 12px` less the hairline the card already draws.
        let timeline = timeline_layer().child(
            div()
                .id("timeline-container")
                .relative()
                .flex()
                .flex_col()
                .gap(px(timeline::TIMELINE_HEADER_GAP))
                .h_full()
                .overflow_hidden()
                // The container's own `onMouseDown` -- a press
                // anywhere in the timeline seeks to that point when it
                // is released (`TL/index.tsx:1155-1169`). The ruler's
                // dedicated surface below sits on top of it and takes
                // precedence, exactly as its `z-40` does.
                .when(live, |this| {
                    this.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.timeline_mouse_down(event, false, window, cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                            this.timeline_mouse_up(cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            if f32::from(event.position.x) >= timeline::content_left() {
                                cx.stop_propagation();
                                this.open_timeline_menu(event.position, window, cx);
                            }
                        }),
                    )
                })
                // `onMouseMove` -> `previewTime` (`:1170-1184`).
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                    this.timeline_hover(f32::from(event.position.x), window, cx);
                }))
                .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                    if !*hovered {
                        this.timeline_hover_leave(window, cx);
                    }
                }))
                // `onWheel` (`:1189-1207`) and the pinch the webview
                // would have delivered as `ctrl+wheel`.
                .on_scroll_wheel(
                    cx.listener(|this, event: &gpui::ScrollWheelEvent, window, cx| {
                        this.timeline_wheel(event, window, cx);
                    }),
                )
                .on_pinch(cx.listener(|this, event: &gpui::PinchEvent, window, cx| {
                    this.timeline_pinch(event, window, cx);
                }))
                .child(self.render_timeline_header(viewport_width, live, cx))
                .child(self.render_timeline_body(viewport_width, cx)),
        );
        if self.blank_start_leaving(cx).is_some() {
            return div()
                .size_full()
                .child(self.with_timeline_overlay(timeline, viewport_width, cx))
                .with_animation(
                    "timeline-after-blank-start",
                    Animation::new(Duration::from_millis(260)),
                    |timeline, progress| timeline.opacity(1. - (1. - progress).powi(3)),
                )
                .into_any_element();
        }
        timeline.into_any_element()
    }

    /// Whether the playhead, the ghost line and the minimap are drawn inside
    /// the rows layer rather than over it: while the timeline is not up yet,
    /// and during the fade after the blank slate, which fades them together.
    fn timeline_merged(&self, cx: &gpui::App) -> bool {
        !self.project_ready() || self.blank_start_shown() || self.blank_start_leaving(cx).is_some()
    }

    /// The lines drawn over the rows. A playhead tick or a ghost-line move
    /// repaints only this layer; the rows stay cached under it.
    fn render_timeline_overlay(
        &mut self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let merged = self.timeline_merged(cx);
        self.timeline_overlay_merged.set(Some(merged));
        if merged {
            return div().size_full().into_any_element();
        }
        self.with_timeline_overlay(timeline_layer(), viewport_width, cx)
            .into_any_element()
    }

    fn with_timeline_overlay(
        &self,
        layer: gpui::Div,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = self.theme;
        let content_width = timeline::content_width(viewport_width);
        let live = self.transport.is_some();
        let playhead_x = timeline::playhead_offset(self.timeline_drawn, content_width);
        let ghost_x = timeline::ghost_offset(self.view, content_width);
        let (_, minimap_width) = timeline::minimap_bounds(viewport_width);
        layer
            // The minimap's 4px scroll indicator sits in the card's bottom
            // padding, under the last row rather than over it.
            .child(
                div()
                    .id("timeline-minimap")
                    .absolute()
                    .bottom(px((TIMELINE_BOTTOM_PADDING - MINIMAP_HEIGHT) / 2.))
                    .right(px(TIMELINE_PADDING))
                    .w(px(minimap_width))
                    .h(px(MINIMAP_HEIGHT))
                    .when(
                        live && self.total_duration() - self.view.transform.zoom > 0.01,
                        |bar| {
                            bar.cursor_pointer()
                                .capture_any_mouse_down(cx.listener(Self::minimap_mouse_down))
                                .on_mouse_move(cx.listener(|this, _, window, cx| {
                                    if this.minimap_drag.is_none() {
                                        this.timeline_hover_leave(window, cx);
                                        cx.stop_propagation();
                                    }
                                }))
                        },
                    )
                    .child(timeline::render_minimap(
                        &theme,
                        &self.timeline,
                        self.view,
                        minimap_width,
                        self.total_duration(),
                    )),
            )
            // The hover ghost (`TL/index.tsx:1246-1278`). Drawn only
            // while paused and while the pointer is over the content
            // column.
            .children(self.render_range_band(viewport_width))
            .children(self.render_marquee(viewport_width))
            .children(
                ghost_x
                    .filter(|_| !self.markers.mode)
                    .map(|x| timeline::render_preview_line(&theme, x)),
            )
            .children(self.render_marker_lines(viewport_width))
            .children(self.render_marker_ghost(viewport_width))
            // The playhead (`:1279-1295`). It dims to 50 % in split
            // mode, where the cut line is the thing to watch
            // (`TL/index.tsx:1281`).
            .child(timeline::render_playhead(
                &theme,
                playhead_x,
                if self.split_mode { 0.5 } else { 1. },
            ))
            // The split preview (`TL/index.tsx:1296-1316`): a 1px
            // column at the cut, the accent with an 8px marker when it
            // snapped to a boundary and grey otherwise.
            .children(self.split_mode.then_some(()).and_then(|()| {
                let (time, snapped) = self.split_preview?;
                let x = ((time - self.view.transform.position)
                    / self.view.transform.secs_per_pixel(content_width))
                    as f32;
                Some(render_split_preview(&theme, x, snapped, true))
            }))
            // The drag-snap guide: while a trim, move or create is
            // magnetised onto an edge, a 1px accent column marks it.
            .children(self.drag_snap_time.and_then(|time| {
                let x = ((time - self.view.transform.position)
                    / self.view.transform.secs_per_pixel(content_width))
                    as f32;
                x.is_finite()
                    .then(|| render_split_preview(&theme, x, true, false))
            }))
    }

    /// Settles what the overlay draws from the clock before either timeline
    /// layer is built: the playhead runs ahead of the last engine sample while
    /// playing, and the follow scroll moves the viewport the rows are drawn
    /// at.
    fn settle_timeline_playhead(&mut self) {
        if !self.project_ready() || self.blank_start_shown() {
            return;
        }
        // While playing, the drawn line runs ahead by the wall-clock elapsed
        // since the last applied sample so the 60Hz ticker's redraws land
        // between events instead of on them -- but only once this play epoch
        // has actually produced a sample (`playhead_extrapolation`).
        let mut playhead_view = {
            let mut view = self.view;
            let ahead = playhead_extrapolation(
                self.playing,
                self.playhead_epoch_live,
                self.last_playhead_redraw.elapsed().as_secs_f64(),
                self.preview_speed.as_f64(),
            );
            if ahead > 0.0 {
                view.playhead = (view.playhead + ahead).min(self.total_duration());
            }
            view
        };
        if self.playing {
            let interacting = self.scrub.is_some()
                || self.drag.is_some()
                || self.lane_reorder.is_some()
                || self.minimap_drag.is_some()
                || self.zoom_slider_drag;
            let total = self.total_duration();
            self.playback_follow.update(
                &mut self.view.transform,
                playhead_view.playhead,
                total,
                Instant::now(),
                interacting,
            );
            playhead_view.transform = self.view.transform;
        }
        self.timeline_drawn = playhead_view;
    }

    /// The rows layer, reused from its cache unless the viewport or a create
    /// ghost moved since it was built. The follow scroll moves the viewport
    /// in the root's render, too late for a notify to reach this frame, so a
    /// changed key renders the rows in place instead; that also drops the
    /// stale cache, which the next frame rebuilds.
    fn timeline_rows_element(&self, cx: &gpui::App) -> gpui::AnyElement {
        let rows = self.timeline_view.clone();
        if self.timeline_rows_key.get()
            == Some(timeline_rows_key(self.view, self.timeline_merged(cx)))
        {
            rows.cached(StyleRefinement::default().w_full().h_full())
                .into_any_element()
        } else {
            rows.into_any_element()
        }
    }

    fn timeline_overlay_element(&self, cx: &gpui::App) -> gpui::AnyElement {
        let overlay = self.timeline_overlay_view.clone();
        if self.timeline_overlay_merged.get() == Some(self.timeline_merged(cx)) {
            overlay
                .cached(StyleRefinement::default().w_full().h_full())
                .into_any_element()
        } else {
            overlay.into_any_element()
        }
    }

    /// The 26px header strip (`TL/index.tsx:1220-1245`): the ruler, the "Add
    /// track" trigger over the gutter, and the scrub surface over everything
    /// right of `TRACK_GUTTER - START_SNAP_PX`.
    fn render_timeline_header(
        &self,
        viewport_width: f32,
        live: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .relative()
            .h(px(TIMELINE_HEADER_HEIGHT))
            .flex_none()
            .child(timeline::render_ruler(
                &self.theme,
                self.view,
                viewport_width,
            ))
            // `absolute inset-y-0 right-0 z-40` at
            // `left: TRACK_GUTTER - START_SNAP_PX` -- the ruler's scrub
            // surface, which reaches into the snap-to-zero zone so hitting
            // 0:00 is not a battle (`TL/index.tsx:1237-1244`).
            .when(live, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(TRACK_GUTTER - START_SNAP_PX as f32))
                        .right_0()
                        .cursor(gpui::CursorStyle::ResizeLeftRight)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.timeline_mouse_down(event, true, window, cx);
                            }),
                        ),
                )
            })
            // `TrackManager`'s trigger. Drawn after the scrub surface so a
            // press anywhere on it opens the tray.
            .child(
                div()
                    .id("add-track")
                    .absolute()
                    .bottom_0()
                    .left(px(4.))
                    .max_w(px(TRACK_ICON_WIDTH - 4.))
                    .h(px(TIMELINE_HEADER_HEIGHT))
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .justify_start()
                    .gap(px(6.))
                    .pl(px(9.))
                    .pr(px(12.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .map(|this| add_track_paint(this, &theme))
                    .active(|style| style.opacity(0.8))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                    .tooltip(move |_, cx| {
                        ui::Tooltip::new(&theme, tr::editor::window::add_track::button()).view(cx)
                    })
                    .child(
                        svg()
                            .path(if self.add_track.is_some() {
                                "icons/x-mark.svg"
                            } else {
                                "icons/plus.svg"
                            })
                            .size(px(14.))
                            .flex_none()
                            .text_color(gpui::white()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(tr::editor::window::add_track::button()),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                        this.open_add_track(window, cx);
                    })),
            )
            .children(self.render_marker_flags(viewport_width, cx))
    }

    /// The scroll body (`TL/index.tsx:1317-1499`): `relative flex-1 min-h-0`
    /// carrying the edge-fade mask, with `absolute inset-0 overflow-y-auto
    /// overflow-x-hidden pr-1` inside it and the rows in a `flex flex-col
    /// gap-2 min-h-full`.
    fn render_timeline_body(
        &self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let camera3d_preview = self.camera3d_auto_preview();
        // The ghost trim and its release animation draw from a patched copy
        // of the model; everything else draws the real one.
        let display = self.display_timeline_model();
        let model = display.as_ref().unwrap_or(&self.timeline);
        let ui = timeline::SegmentUi {
            selection: self.selection.as_ref(),
            group: &self.range.group,
            split_mode: self.split_mode,
            marker_mode: self.markers.mode
                || self.range.mode
                || matches!(self.scrub, Some(Scrub::Range { .. })),
            hovered: self.hovered_segment,
            dragging: self.drag.is_some(),
            voiceover: self.voiceover_range(),
            audio_picker_lane: match self.audio_picker {
                Some(crate::editor_audio::AudioPicker::Add { lane }) => Some(lane),
                _ => None,
            },
            // No create ghost while a generated set is on its way either.
            hovering_generate_zoom: self.hovering_generate_zoom || self.generating_auto_zoom,
            scene_preview_time: self.scene_preview_time,
            camera3d_preview: &camera3d_preview,
            camera3d_editing_end: self.sidebar.editing_end_pose,
            key_lane_offer: self.key_lane_offer,
        };
        let mut rows = div()
            .flex()
            .flex_col()
            .gap(px(TRACK_ROW_GAP))
            .min_h_full()
            .w_full()
            .when(self.markers.mode || self.range.mode, |rows| {
                rows.cursor(gpui::CursorStyle::Crosshair)
            });

        // The empty 3D lane's two openings, drawn like the zoom lane's
        // Generate row rather than as inert copy: this is where a shot is
        // made from nothing.
        let camera3d_prompt =
            model.segments(TrackKind::ThreeD).is_empty() && self.transport.is_some();
        let zoom_prompt = !self.zoom_prompt_dismissed
            && model.segments(TrackKind::Zoom).is_empty()
            && self
                .summary()
                .is_some_and(|summary| summary.has_cursor_data)
            && self.transport.is_some();
        let pending_row = ui
            .voiceover
            .map(|(_, _, lane, _)| TrackRow {
                kind: TrackKind::Audio,
                lane,
            })
            .filter(|row| !model.rows.contains(row));
        for row in model.rows.iter().chain(pending_row.iter()) {
            let kind = row.kind;
            let lane = row.lane;
            let track_row = *row;
            let overlay = kind.overlay_track(lane).is_some();
            let can_reorder = Self::lane_reorderable(kind)
                && model
                    .rows
                    .iter()
                    .filter(|candidate| {
                        if overlay {
                            candidate.kind.overlay_track(candidate.lane).is_some()
                        } else {
                            candidate.kind == kind
                        }
                    })
                    .count()
                    > 1;
            let row_hovered = self.view.hovered_track == Some(kind);
            let reorder_source = self
                .lane_reorder
                .is_some_and(|reorder| reorder.dragging && reorder.source == track_row);
            let insertion_before = self.lane_reorder.and_then(|reorder| {
                if !reorder.dragging
                    || !self.lane_reorder_position_valid(
                        reorder.source,
                        reorder.pointer_x,
                        reorder.pointer_y,
                    )
                {
                    return None;
                }
                let rows = self.lane_reorder_rows(reorder.source);
                let source_index = rows
                    .iter()
                    .position(|candidate| *candidate == reorder.source)?;
                if reorder.target_index == source_index {
                    return None;
                }
                let remaining = rows
                    .into_iter()
                    .filter(|candidate| *candidate != reorder.source)
                    .collect::<Vec<_>>();
                let (indicator, before) = remaining
                    .get(reorder.target_index)
                    .copied()
                    .map(|indicator| (indicator, true))
                    .or_else(|| {
                        remaining
                            .last()
                            .copied()
                            .map(|indicator| (indicator, false))
                    })?;
                (indicator == *row).then_some(before)
            });
            // `TrackRow`'s hover-reveal delete (`TL/index.tsx:1505-1546`):
            // caption/keyboard delete themselves, the multi-lane tracks delete
            // one lane, and zoom/3D/scene offer "Clear all" once they have
            // segments. The clip row has none.
            let delete_label = match kind {
                TrackKind::Clip => None,
                TrackKind::Caption | TrackKind::Keyboard => {
                    Some(tr::editor::window::track::delete())
                }
                TrackKind::Text
                | TrackKind::Shape
                | TrackKind::Mask
                | TrackKind::Audio
                | TrackKind::Style
                | TrackKind::Image => Some(tr::editor::window::track::delete()),
                TrackKind::Zoom | TrackKind::ThreeD | TrackKind::Scene => {
                    (!model.segments(kind).is_empty()).then(tr::editor::window::track::clear_all)
                }
            };
            rows = rows.child(
                div()
                    .id(gpui::ElementId::NamedInteger(
                        "timeline-row".into(),
                        (kind as usize as u64) << 16 | row.lane as u64,
                    ))
                    .relative()
                    .debug_selector(move || format!("timeline-row-{kind:?}-{lane}"))
                    // Every track sets `hoveredTrack` on enter and clears it
                    // on leave (`TL/ZoomTrack.tsx:170-171` and its eight
                    // siblings); the zoom and 3D tracks read it to decide
                    // whether to draw their new-segment ghost.
                    .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                        this.set_hovered_track(hovered.then_some(kind), window, cx);
                        if !*hovered
                            && this.hovered_segment.map(|(kind, lane, _)| (kind, lane))
                                == Some((kind, lane))
                        {
                            this.hovered_segment = None;
                            this.split_preview = None;
                            this.invalidate_hover_chrome(cx);
                        }
                    }))
                    // The per-segment hover the trim handles' reveal reads,
                    // and split mode's cut preview.
                    .on_mouse_move(
                        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                            this.track_hover(kind, lane, event, window, cx);
                        }),
                    )
                    // The press: a handle, a body or bare track, resolved by
                    // the same geometry the row was drawn from.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.range.pending_add = None;
                            if f32::from(event.position.x) < timeline::content_left() {
                                if can_reorder {
                                    this.begin_lane_reorder(track_row, event.position, window, cx);
                                } else {
                                    this.select_lane_header(kind, lane, cx);
                                }
                                cx.stop_propagation();
                            } else {
                                this.track_mouse_down(kind, lane, event, window, cx);
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, window, cx| {
                            this.lane_mouse_up(window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if f32::from(event.position.x) >= timeline::content_left() {
                                this.track_context_menu(kind, lane, event, window, cx);
                            }
                        }),
                    )
                    .child(timeline::render_row(
                        &theme,
                        model,
                        *row,
                        self.view,
                        viewport_width,
                        ui,
                    ))
                    .when(reorder_source, |this| this.opacity(0.45))
                    .children(insertion_before.map(|before| {
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .when(before, |this| this.top(px(1.)))
                            .when(!before, |this| this.bottom(px(1.)))
                            .h(px(2.))
                            .rounded_full()
                            .bg(Hsla::from(theme.editor.accent))
                    }))
                    // The reorder grip takes the gutter tile's place while
                    // the row is hovered, so the two never overlap.
                    .children(can_reorder.then(|| {
                        div()
                            .id(gpui::ElementId::NamedInteger(
                                "track-reorder-grip".into(),
                                (kind as usize as u64) << 16 | lane as u64,
                            ))
                            .absolute()
                            .left_0()
                            .top_0()
                            .w(px(TRACK_ICON_WIDTH))
                            .h(px(model.track_height()))
                            .flex()
                            .items_center()
                            .justify_start()
                            .pl(px(4.))
                            .cursor(if self.lane_reorder.is_some() {
                                gpui::CursorStyle::ClosedHand
                            } else {
                                gpui::CursorStyle::OpenHand
                            })
                            .when(row_hovered, |this| {
                                this.child(
                                    div()
                                        .size(px(22.))
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(Hsla::from(theme.editor.ctl_active))
                                        .child(
                                            svg()
                                                .path("icons/grip-vertical.svg")
                                                .size(px(14.))
                                                .text_color(Hsla::from(theme.editor.text_3)),
                                        ),
                                )
                            })
                    }))
                    // The empty zoom track's generate prompt
                    // (`TL/ZoomTrack.tsx:297-336`): a centered button plus a
                    // session-dismiss X, shown while cursor data exists.
                    .children(
                        (kind == TrackKind::Clip
                            && !ui.split_mode
                            && !ui.marker_mode
                            && !self
                                .drag
                                .is_some_and(|drag| matches!(drag.kind, DragKind::ClipBody(_))))
                        .then(|| self.render_transition_overlays(model, viewport_width, cx)),
                    )
                    .children(
                        (kind == TrackKind::Clip
                            && !ui.split_mode
                            && !ui.marker_mode
                            && !ui.dragging)
                            .then(|| self.render_clip_speed_overlays(model, viewport_width, cx)),
                    )
                    .children(
                        (kind == TrackKind::Clip)
                            .then(|| self.render_clip_drag(viewport_width))
                            .flatten(),
                    )
                    // The empty zoom lane's prompt, as the same dashed row
                    // every other empty lane draws.
                    .children((kind == TrackKind::Zoom && zoom_prompt).then(|| {
                        let generating = self.generating_auto_zoom;
                        let hovering = self.hovering_generate_zoom;
                        div()
                            .id("zoom-generate-prompt")
                            .debug_selector(|| "zoom-generate-prompt".into())
                            .absolute()
                            .left(px(timeline::TRACK_GUTTER))
                            .right_0()
                            .top_0()
                            .bottom_0()
                            // Only the copy and its buttons take the press;
                            // the rest of the lane still creates a zoom
                            // (`TL/ZoomTrack.tsx:308-313`). While generating,
                            // the whole lane holds still: the result replaces
                            // every zoom, so one made meanwhile would vanish.
                            .when(generating, |lane| {
                                lane.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|_, _, _, cx| cx.stop_propagation()),
                                )
                            })
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .pl(px(10.))
                                    .pr(px(32.))
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(Hsla::from(if hovering {
                                        theme.editor.text_2
                                    } else {
                                        theme.editor.text_3
                                    }))
                                    .child(
                                        div()
                                            .id("zoom-generate-hit")
                                            .debug_selector(|| "zoom-generate-hit".into())
                                            .min_w_0()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(10.))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|_, _, _, cx| cx.stop_propagation()),
                                            )
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                if this.hovering_generate_zoom != *hovered {
                                                    this.hovering_generate_zoom = *hovered;
                                                    cx.notify();
                                                }
                                            }))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(self.auto_zoom_prompt()),
                                            )
                                            .child(
                                                ui::Button::editor(
                                                    &theme,
                                                    "zoom-generate-button",
                                                    ui::ButtonVariant::Primary,
                                                    ui::ButtonSize::Sm,
                                                )
                                                .label(if generating {
                                                    tr::editor::window::zoom_lane::generating()
                                                } else {
                                                    tr::editor::window::zoom_lane::generate()
                                                })
                                                .radius(px(7.))
                                                .disabled(generating)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.generate_auto_zoom(window, cx);
                                                })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("zoom-generate-dismiss-hit")
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_, _, _, cx| cx.stop_propagation()),
                                    )
                                    .absolute()
                                    .top(px((model.track_height() - 20.) / 2.))
                                    .right(px(6.))
                                    .child(
                                        ui::IconButton::new("zoom-generate-dismiss", "icons/x.svg")
                                            .size(px(20.))
                                            .icon_size(px(12.))
                                            .color(Hsla::from(theme.editor.text_3))
                                            .hover_bg(Hsla::from(theme.editor.ctl_hover))
                                            .disabled(generating)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.zoom_prompt_dismissed = true;
                                                this.hovering_generate_zoom = false;
                                                cx.notify();
                                            })),
                                    ),
                            )
                    }))
                    .children((kind == TrackKind::ThreeD && camera3d_prompt).then(|| {
                        div()
                            .id("camera3d-empty-prompt")
                            .absolute()
                            .left(px(timeline::TRACK_GUTTER))
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .rounded(px(8.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(Hsla::from(if row_hovered {
                                theme.editor.text_2
                            } else {
                                theme.editor.text_3
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _, _, cx| cx.stop_propagation()),
                            )
                            // Closed, the lane offers the two ways in. Open,
                            // the same row becomes the count picker, so the
                            // question is asked where the answer will land.
                            .when(!self.camera3d_picker, |this| {
                                this.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(tr::editor::window::camera3d_lane::prompt()),
                                )
                                .child(
                                    ui::Button::editor(
                                        &theme,
                                        "camera3d-auto-scene",
                                        ui::ButtonVariant::Primary,
                                        ui::ButtonSize::Sm,
                                    )
                                    .label(tr::editor::window::camera3d_lane::auto_scene())
                                    .radius(px(7.))
                                    .on_click(cx.listener(
                                        |this, _, _window, cx| {
                                            this.open_camera3d_picker(cx);
                                        },
                                    )),
                                )
                            })
                            .when(self.camera3d_picker, |this| {
                                let maximum = crate::editor_panels::max_auto_camera3d_shots(
                                    self.total_duration(),
                                );
                                this.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(Hsla::from(theme.editor.text_2))
                                        .child(tr::editor::window::camera3d_lane::how_many()),
                                )
                                .child(self.render_camera3d_count_pills("lane", 0, maximum, cx))
                                .child(
                                    ui::IconButton::new("camera3d-picker-close", "icons/x.svg")
                                        .size(px(22.))
                                        .icon_size(px(12.))
                                        .color(Hsla::from(theme.editor.text_3))
                                        .hover_bg(Hsla::from(theme.editor.ctl_hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_camera3d_picker(cx);
                                        })),
                                )
                            })
                            .child(
                                ui::Button::editor(
                                    &theme,
                                    "camera3d-add-shot",
                                    ui::ButtonVariant::Outline,
                                    ui::ButtonSize::Sm,
                                )
                                .label(tr::editor::window::camera3d_lane::add_shot())
                                .radius(px(7.))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        // The playhead, not the pointer: the
                                        // pointer is over this button.
                                        let time = this.playhead;
                                        this.add_camera3d_shot_at(time, window, cx);
                                    },
                                )),
                            )
                    }))
                    // The lane's delete: a ghost that only appears with the
                    // row under the pointer, and only turns red under its own.
                    .children(delete_label.map(|_| {
                        let hovered = self.hovered_gutter == Some((kind, lane));
                        div()
                            .id(gpui::ElementId::NamedInteger(
                                "track-gutter".into(),
                                (kind as usize as u64) << 16 | lane as u64,
                            ))
                            .absolute()
                            .left(px(timeline::TRACK_GUTTER - 24.))
                            .top(px((model.track_height() - 20.) / 2.))
                            .w(px(20.))
                            .h(px(20.))
                            .on_hover(cx.listener(move |this, entered: &bool, _, cx| {
                                let next = if *entered {
                                    Some((kind, lane))
                                } else if this.hovered_gutter == Some((kind, lane)) {
                                    None
                                } else {
                                    this.hovered_gutter
                                };
                                if this.hovered_gutter != next {
                                    this.hovered_gutter = next;
                                    cx.notify();
                                }
                            }))
                            .when(row_hovered || hovered, |this| {
                                this.cursor_pointer()
                                    .tab_index(0)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .bg(Hsla::from(theme.editor.ctl_active))
                                    .text_color(if hovered {
                                        Hsla::from(theme.red_9)
                                    } else {
                                        Hsla::from(theme.editor.text_3)
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            match kind {
                                                TrackKind::Caption | TrackKind::Keyboard => {
                                                    this.delete_single_track(kind, window, cx);
                                                }
                                                TrackKind::Text
                                                | TrackKind::Shape
                                                | TrackKind::Mask
                                                | TrackKind::Audio
                                                | TrackKind::Style
                                                | TrackKind::Image => {
                                                    this.delete_track_lane(kind, lane, window, cx);
                                                }
                                                TrackKind::Zoom
                                                | TrackKind::ThreeD
                                                | TrackKind::Scene => {
                                                    this.clear_track_segments(kind, window, cx);
                                                }
                                                TrackKind::Clip => {}
                                            }
                                        }),
                                    )
                                    .child(svg().path("icons/trash.svg").size(px(13.)).text_color(
                                        if hovered {
                                            Hsla::from(theme.red_9)
                                        } else {
                                            Hsla::from(theme.editor.text_3)
                                        },
                                    ))
                            })
                    })),
            );
        }

        let reorder_ghost = self.lane_reorder.filter(|reorder| reorder.dragging);

        div()
            .relative()
            .flex_1()
            .min_h_0()
            // Clipped side to side only. The scroller keeps scrolled rows out
            // of the ruler on its own; the glows under lit segments may spread
            // past the lanes, up over the ruler, and fade out there.
            .overflow_x_hidden()
            .children(timeline::render_segment_glows(
                &theme,
                model,
                self.view,
                viewport_width,
                ui,
                f32::from(self.timeline_scroll.offset().y),
            ))
            .child(
                div()
                    .id("timeline-scroll")
                    .absolute()
                    .inset_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.timeline_scroll)
                    .pr(px(SCROLL_BODY_PADDING_RIGHT))
                    .on_scroll_wheel(cx.listener(
                        |this, event: &gpui::ScrollWheelEvent, window, cx| {
                            if !event.modifiers.control && !this.wheel_pans_time(event, window) {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(rows),
            )
            .children(reorder_ghost.map(|reorder| {
                let bounds = self.timeline_scroll.bounds();
                let height = model.track_height();
                let max_top = (f32::from(bounds.size.height) - height).max(0.);
                let top =
                    (reorder.pointer_y - f32::from(bounds.top()) - height / 2.).clamp(0., max_top);
                div()
                    .absolute()
                    .left_0()
                    .top(px(top))
                    .w(px(TRACK_ICON_WIDTH))
                    .h(px(height))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(Hsla::from(theme.editor.accent))
                    .bg(Hsla::from(theme.editor.card))
                    .shadow_lg()
                    .cursor(gpui::CursorStyle::ClosedHand)
                    .child(
                        svg()
                            .path("icons/grip-vertical.svg")
                            .size(px(14.))
                            .flex_none()
                            .text_color(Hsla::from(theme.editor.text_3)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.editor.text_2))
                            .child(format!(
                                "{} {}",
                                reorder.source.kind.label(),
                                reorder.source.lane + 1
                            )),
                    )
            }))
    }
}

fn render_split_preview(theme: &Theme, x: f32, snapped: bool, splitting: bool) -> impl IntoElement {
    let color = Hsla::from(theme.editor.accent);
    div()
        .absolute()
        .left(px(TIMELINE_PADDING + TRACK_GUTTER + x))
        .top(px(timeline::PLAYHEAD_TOP_OFFSET))
        .bottom_0()
        .w(px(if splitting { 2. } else { 1. }))
        .bg(color)
        .when(splitting, |this| {
            this.child(
                div()
                    .absolute()
                    .top(px(-20.))
                    .left(px(-9.))
                    .size(px(20.))
                    .rounded(px(5.))
                    .bg(color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path("icons/scissors.svg")
                            .size(px(12.))
                            .text_color(gpui::white()),
                    ),
            )
        })
        .when(snapped && !splitting, |this| {
            this.child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(-3.5))
                    .size(px(8.))
                    .rounded(px(2.))
                    .bg(color),
            )
        })
}

/// `isAtEnd()` (`Player.tsx:156-159`).
fn is_at_end(total: f64, playhead: f64) -> bool {
    total > 0.0 && total - playhead <= 0.1
}

/// The timeline card's inside, at the brief's `10px 12px 12px` less the
/// hairline the card already draws. The rows and the overlay above them are
/// both laid out in it.
fn timeline_layer() -> gpui::Div {
    div()
        .size_full()
        .min_h_0()
        .relative()
        .overflow_hidden()
        .pt(px(TIMELINE_TOP_PADDING))
        .pl(px(TIMELINE_PADDING))
        .pr(px(TIMELINE_PADDING))
        .pb(px(TIMELINE_BOTTOM_PADDING))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TransportClock {
    seconds: u64,
    shows_play: bool,
    zoom: f64,
}

/// What the transport bar draws from the playhead: the clock, which reads the
/// hover time when there is one and shows whole seconds, the play button and
/// the zoom slider.
fn transport_clock(view: TimelineView, playhead: f64, shows_play: bool) -> TransportClock {
    TransportClock {
        seconds: view.preview_time.unwrap_or(playhead).max(0.0).floor() as u64,
        shows_play,
        zoom: view.transform.zoom,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TimelineRowsKey {
    transform: Transform,
    ghost_time: Option<f64>,
    merged: bool,
}

/// The zoom and 3D lanes draw a create ghost at the pointer time while they
/// are hovered; every other lane ignores where the pointer is.
fn timeline_rows_key(view: TimelineView, merged: bool) -> TimelineRowsKey {
    TimelineRowsKey {
        transform: view.transform,
        ghost_time: matches!(
            view.hovered_track,
            Some(TrackKind::Zoom | TrackKind::ThreeD)
        )
        .then_some(view.preview_time)
        .flatten(),
        merged,
    }
}

/// The most the drawn playhead may run ahead of the last applied engine
/// sample. Big enough to bridge a render stall, small enough that a wrongly
/// anchored extrapolation cannot wander far.
const MAX_PLAYHEAD_EXTRAPOLATION: f64 = 0.25;

/// How far ahead of the last applied playhead sample the *drawn* line may
/// extrapolate, in seconds.
///
/// The Tauri editor draws `editorState.playbackTime` exactly where the last
/// engine event put it (`TL/index.tsx:1288`); this port extrapolates by the
/// wall clock between events so the 60Hz ticker's repaints land between them.
/// That extrapolation is only honest once the *current* play epoch has
/// produced a sample: pressing play flips `playing` immediately, but the
/// engine takes hundreds of milliseconds to come up (`start_playback` decodes
/// music tracks and warms the decoders), and the anchor instant still dates
/// from the previous epoch -- a seek echo or the last run's final frame. Off
/// a stale anchor the first paint after play drew the playhead up to 0.25s
/// ahead of where it stood, and the engine's first real sample snapped it
/// back: the "playhead jumps on play, then goes back" glitch. So: no epoch
/// sample yet, no extrapolation -- the line holds still, which is exactly
/// what the engine is doing.
fn playhead_extrapolation(
    playing: bool,
    epoch_has_sample: bool,
    since_last_sample: f64,
    speed: f64,
) -> f64 {
    if !playing || !epoch_has_sample {
        return 0.0;
    }
    since_last_sample.clamp(0.0, MAX_PLAYHEAD_EXTRAPOLATION) * speed
}

/// `<` and `>` step the preview speed down and up. Matched on the typed
/// character, so the keys follow the keyboard layout: Shift-comma and
/// Shift-period on US layouts, the dedicated `<>` key on many European ones.
fn preview_speed_shortcut(keystroke: &gpui::Keystroke) -> Option<bool> {
    let modifiers = keystroke.modifiers;
    if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
        return None;
    }
    let typed = keystroke.key_char.as_deref();
    let shifted = |key: &str, symbol: &str| {
        modifiers.shift && keystroke.key == key && typed.is_none_or(|typed| typed == symbol)
    };
    if typed == Some(">") || keystroke.key == ">" || shifted(".", ">") {
        Some(true)
    } else if typed == Some("<") || keystroke.key == "<" || shifted(",", "<") {
        Some(false)
    } else {
        None
    }
}

fn dismiss_indexed_sidebar_menu(menu: &mut Option<crate::editor_tabs::OpenMenu>) {
    use crate::editor_tabs::SidebarMenu;

    let indexed = menu.as_ref().is_some_and(|menu| match menu.kind {
        SidebarMenu::TextFontFamily(_)
        | SidebarMenu::TextWeight(_)
        | SidebarMenu::Camera3DEasing(_) => true,
        SidebarMenu::BackgroundCornerStyle
        | SidebarMenu::BackgroundPaddingMode
        | SidebarMenu::CameraBlur
        | SidebarMenu::CameraShape
        | SidebarMenu::CameraCornerStyle
        | SidebarMenu::AudioStereo
        | SidebarMenu::CaptionModel
        | SidebarMenu::CaptionLanguage
        | SidebarMenu::CaptionFont
        | SidebarMenu::CaptionHighlightStyle
        | SidebarMenu::CaptionPosition
        | SidebarMenu::CaptionAnimation
        | SidebarMenu::CaptionWeight
        | SidebarMenu::KeyboardFont
        | SidebarMenu::KeyboardWeight => false,
    });
    if indexed {
        *menu = None;
    }
}

fn is_playback_shortcut(
    keystroke: &gpui::Keystroke,
    text_input_focused: bool,
    menu_open: bool,
) -> bool {
    keystroke.key == "space" && !keystroke.modifiers.modified() && !text_input_focused && !menu_open
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_appearance(window, cx);
        self.sync_locale();
        self.sync_imported_waveforms(cx);
        if self.key_lane_stale && self.project_ready() {
            self.key_lane_stale = false;
            self.ensure_key_lane_offer(cx);
        }
        let title_disabled = !self.visual_ready();
        if self.name_input.read(cx).is_disabled() != title_disabled {
            self.name_input
                .update(cx, |input, cx| input.set_disabled(title_disabled, cx));
        }
        // Fields first: a field created this frame has no text yet, and gpui
        // only renders on invalidation, so syncing before creating would leave
        // a brand-new box empty until something else asked for a frame.
        self.with_style_controls(|this| {
            this.prepare_sidebar_fields(window, cx);
            this.prepare_animated_gradient_fields(window, cx);
            this.prepare_cursor_fields(window, cx);
            this.sync_hex_inputs(window, cx);
            this.sync_picker_hex(window, cx);
        });
        self.prepare_frame_fields(window, cx);
        self.sync_crop_container(window);
        self.sidebar.release_retired_images(window);
        self.release_stale_clip_thumbnails(window);
        let theme = self.theme;
        // The timeline's own bounds are what `secsPerPixel` divides by, and
        // this window is resizable, so read them off the viewport rather than
        // assuming the default width.
        let viewport_width: f32 = window.viewport_size().width.into();

        let layout = EditorVerticalLayout::new(
            f32::from(window.viewport_size().height),
            self.preferred_timeline_height(),
        );

        // `onMount`'s `checkBounds` (`TL/index.tsx:689-703`): once the
        // timeline has a width, zoom in until a segment would be at least
        // 80px. The source retries every 10ms until the bounds exist; here the
        // first render that knows both the width and a duration is that
        // moment, and `fitted` makes it once-only exactly as the mount hook is.
        if !self.fitted && self.total_duration() > 0.0 {
            self.fitted = true;
            let total = self.total_duration();
            match self
                .restore_transform
                .take()
                .and_then(|saved| Transform::restored(saved, total))
            {
                Some(transform) => self.view.transform = transform,
                None => self
                    .view
                    .transform
                    .fit_on_mount(timeline::content_width(viewport_width), total),
            }
        }

        if self.export.is_some() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .font_family(crate::theme::UI_FONT)
                .locale_font()
                .bg(self.root_bg())
                .text_color(Hsla::from(theme.gray_12))
                .track_focus(&self.focus)
                .child(self.render_export_page(window, cx));
        }

        self.settle_timeline_playhead();

        let timeline_drag_cursor = self
            .drag
            .map(|drag| match drag.kind {
                DragKind::Move { .. } => gpui::CursorStyle::ClosedHand,
                DragKind::ClipBody(body) => body.cursor(),
                DragKind::TrimStart { .. }
                | DragKind::TrimEnd { .. }
                | DragKind::ClipTrimStart { .. }
                | DragKind::ClipTrimEnd { .. }
                | DragKind::TransitionDuration { .. } => gpui::CursorStyle::ResizeLeftRight,
                DragKind::CreateZoom { .. } => gpui::CursorStyle::Arrow,
            })
            .or(self
                .lane_reorder
                .filter(|reorder| reorder.dragging)
                .map(|_| gpui::CursorStyle::ClosedHand))
            .or((self.scrub == Some(Scrub::Ruler)).then_some(gpui::CursorStyle::ResizeLeftRight));

        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .bg(self.root_bg())
            .text_color(Hsla::from(theme.gray_12))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::capture_playback_key))
            .on_key_down(cx.listener(Self::on_key))
            .map(|root| self.with_timeline_actions(root, cx))
            // Only the cropper needs key-*up*: its nudge loop runs until every
            // arrow is released (`Cropper.tsx:1025-1051`).
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _window, cx| {
                this.crop_key_up(event, cx);
            }))
            // A drag continues while the pointer is anywhere -- including
            // *outside the window*, which is what `createEventListenerMap(
            // window, {mousemove, mouseup})` gives the source
            // (`TL/index.tsx:938-955`). gpui element listeners are
            // hitbox-gated, so a release past the window edge would never
            // land and the drag would stay armed; window-level listeners are
            // not gated, and macOS keeps routing drag events to the mouse-down
            // window wherever the pointer is.
            // A fast drag can finish before the next frame, so its listeners
            // must already exist when the mouse-down arms it.
            .child({
                let move_editor = cx.entity().downgrade();
                let up_editor = cx.entity().downgrade();
                let hover_editor = cx.entity().downgrade();
                let exit_editor = cx.entity().downgrade();
                gpui::canvas(
                    |_bounds, _window, _cx| (),
                    move |_bounds, (), window, _cx| {
                        let editor = hover_editor.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Capture {
                                return;
                            }
                            editor
                                .update(cx, |this, cx| {
                                    let hovered = this
                                        .player_panel_bounds
                                        .get()
                                        .is_some_and(|bounds| bounds.contains(&event.position));
                                    this.set_player_panel_hovered(hovered, cx);
                                })
                                .ok();
                        });
                        let editor = exit_editor.clone();
                        window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture {
                                editor
                                    .update(cx, |this, cx| {
                                        this.set_player_panel_hovered(false, cx);
                                    })
                                    .ok();
                            }
                        });
                        let editor = move_editor.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Bubble {
                                return;
                            }
                            let event = event.clone();
                            editor
                                .update(cx, |this, cx| {
                                    if this.mask_drag.is_some() {
                                        this.move_mask_drag(&event, cx);
                                        return;
                                    }
                                    if this.scrub.is_none()
                                        && this.drag.is_none()
                                        && this.lane_reorder.is_none()
                                        && this.minimap_drag.is_none()
                                        && this.markers.drag.is_none()
                                    {
                                        return;
                                    }
                                    if !event.dragging() {
                                        // The release happened somewhere the
                                        // window never heard about (another
                                        // app, a system gesture): settle the
                                        // drag at its last state.
                                        this.marker_drag_up(window, cx);
                                        this.window_mouse_up(cx);
                                        this.cancel_clip_body(cx);
                                        this.drag_mouse_up(window, cx);
                                        this.cancel_lane_reorder(cx);
                                        if this.minimap_drag.take().is_some() {
                                            cx.notify();
                                        }
                                        return;
                                    }
                                    if this.lane_reorder.is_some() {
                                        this.update_lane_reorder(event.position, window, cx);
                                        return;
                                    }
                                    if this.markers.drag.is_some() {
                                        this.marker_drag_move(
                                            f32::from(event.position.x),
                                            window,
                                            cx,
                                        );
                                        return;
                                    }
                                    if let Some(drag) = this.minimap_drag {
                                        this.view.transform = drag.update(
                                            f32::from(event.position.x),
                                            this.total_duration(),
                                        );
                                        this.view.preview_time = None;
                                        cx.notify();
                                        return;
                                    }
                                    this.move_timeline_pointer(&event, window, cx);
                                })
                                .ok();
                        });
                        let editor = up_editor.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Bubble
                                || event.button != MouseButton::Left
                            {
                                return;
                            }
                            editor
                                .update(cx, |this, cx| {
                                    if this.mask_drag.is_some() {
                                        this.finish_mask_drag(event.position, window, cx);
                                        return;
                                    }
                                    if this.scrub.is_none()
                                        && this.drag.is_none()
                                        && this.lane_reorder.is_none()
                                        && this.minimap_drag.is_none()
                                        && this.markers.drag.is_none()
                                    {
                                        return;
                                    }
                                    this.marker_drag_up(window, cx);
                                    this.window_mouse_up(cx);
                                    this.release_timeline_pointer(event, window, cx);
                                    this.finish_lane_reorder(window, cx);
                                    if this.minimap_drag.take().is_some() {
                                        this.note_transform("minimap", None);
                                        cx.notify();
                                    }
                                })
                                .ok();
                        });
                    },
                )
                .absolute()
                .inset_0()
            })
            .child(
                self.header
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(px(HEADER_HEIGHT))),
            )
            // `flex overflow-y-hidden flex-col flex-1 gap-2 w-full min-h-0
            // leading-5` (`Editor.tsx:676`).
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pb(px(8.))
                    .overflow_hidden()
                    // No `overflow_hidden` from here down: every card clips its
                    // own children, and an intermediate content mask would cut
                    // the cards' drop shadows off at their own edges.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .gap(px(8.))
                            // The split container: `flex overflow-hidden
                            // flex-row flex-1 min-h-0 px-2`, `min-height:
                            // MIN_PLAYER_HEIGHT`.
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_1()
                                    .min_h_0()
                                    .px(px(8.))
                                    .min_h(px(layout.player_min_height))
                                    .relative()
                                    // The player card.
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h_0()
                                            .overflow_hidden()
                                            .child(self.render_player(cx)),
                                    )
                                    // The gap carries the panel's resize grip;
                                    // the panel is one card whatever its tab,
                                    // at one width, so a switch never moves
                                    // the player.
                                    .children(self.render_side_panel_slot(
                                        viewport_width,
                                        window,
                                        cx,
                                    )),
                            )
                            // The timeline card: the wrapper is owned here so
                            // `render_timeline` keeps laying out inside a plain
                            // box.
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .w_full()
                                    .px(px(8.))
                                    .h(px(layout.timeline_height))
                                    .child(
                                        div()
                                            .size_full()
                                            // Invisible, but kept: the timeline's
                                            // hit-testing still offsets by
                                            // `TIMELINE_CARD_BORDER`.
                                            .border_1()
                                            .border_color(gpui::transparent_black())
                                            .overflow_hidden()
                                            .child(self.timeline_rows_element(cx))
                                            .child(
                                                div()
                                                    .absolute()
                                                    .top_0()
                                                    .left_0()
                                                    .size_full()
                                                    .child(self.timeline_overlay_element(cx)),
                                            ),
                                    )
                                    // The grip rides the gap between the two
                                    // cards rather than taking a strip of the
                                    // player card for itself.
                                    .child(
                                        div()
                                            .id("timeline-resize-handle")
                                            .group("resize-grip")
                                            .absolute()
                                            .left_0()
                                            .right_0()
                                            .top(px(RESIZE_GRIP_TOP))
                                            .h(px(RESIZE_GRIP_HEIGHT))
                                            .flex()
                                            .flex_row()
                                            .items_start()
                                            .justify_center()
                                            .pt(px(RESIZE_GRIP_PILL_TOP))
                                            .cursor(gpui::CursorStyle::ResizeRow)
                                            .tab_index(0)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    |this, event: &MouseDownEvent, window, cx| {
                                                        this.timeline_resize = Some((
                                                            f32::from(event.position.y),
                                                            this.clamp_timeline_height(
                                                                this.preferred_timeline_height(),
                                                                f32::from(
                                                                    window.viewport_size().height,
                                                                ),
                                                            ),
                                                        ));
                                                        cx.notify();
                                                    },
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .h(px(4.))
                                                    .w(px(36.))
                                                    .rounded(px(2.))
                                                    .bg(if self.timeline_resize.is_some() {
                                                        Hsla::from(theme.editor.text_3)
                                                    } else {
                                                        Hsla::from(theme.editor.line_strong)
                                                    })
                                                    .group_hover("resize-grip", |this| {
                                                        this.bg(Hsla::from(theme.editor.text_3))
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
            )
            // The zoom slider's window-wide drag layer, painted last so it is
            // over everything -- the same shape the settings window's sliders
            // use, because gpui has no pointer capture and a 96px row would
            // otherwise lose the drag the moment the pointer left it.
            .children(timeline_drag_cursor.map(|cursor| {
                div()
                    .id("timeline-active-drag-cursor")
                    .absolute()
                    .inset_0()
                    .cursor(cursor)
            }))
            .children(self.timeline_resize.is_some().then(|| {
                ui::Slider::drag_layer(
                    "timeline-height-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        let Some((start_y, start_height)) = this.timeline_resize else {
                            return;
                        };
                        let viewport_height: f32 = window.viewport_size().height.into();
                        let delta = f32::from(event.position.y) - start_y;
                        this.timeline_height_override =
                            Some(this.clamp_timeline_height(start_height - delta, viewport_height));
                        cx.notify();
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.timeline_resize = None;
                        cx.notify();
                    }),
                )
                .cursor(gpui::CursorStyle::ResizeRow)
            }))
            .children(self.panel.resize.is_some().then(|| {
                ui::Slider::drag_layer(
                    "editor-panel-resize-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        let viewport_width = f32::from(window.viewport_size().width);
                        this.panel_resize_move(f32::from(event.position.x), viewport_width, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.panel_resize_end(cx);
                    }),
                )
                .cursor(gpui::CursorStyle::ResizeLeftRight)
            }))
            .children(self.zoom_slider_drag.then(|| {
                ui::Slider::drag_layer(
                    "timeline-zoom-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.apply_zoom_slider(event.position, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.zoom_slider_drag = false;
                        cx.notify();
                    }),
                )
            }))
            .children(self.minimap_drag.map(|drag| {
                div()
                    .id("timeline-minimap-drag")
                    .absolute()
                    .inset_0()
                    .cursor(match drag.kind {
                        timeline::MinimapDragKind::Move => gpui::CursorStyle::ClosedHand,
                        timeline::MinimapDragKind::Left | timeline::MinimapDragKind::Right => {
                            gpui::CursorStyle::ResizeLeftRight
                        }
                    })
            }))
            // The `PositionPad`s use it too: `createEventListenerMap(window,
            // {mousemove, mouseup})` is exactly what the pad's own press
            // installs (`ConfigSidebar.tsx:6264-6271`), and its release is
            // what closes the pad's undo bracket.
            .children(self.voice_eq_dragging().then(|| {
                ui::Slider::drag_layer(
                    "voice-eq-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.voice_eq_mouse_move(event.position, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.voice_eq_mouse_up(cx);
                    }),
                )
                .cursor(gpui::CursorStyle::ClosedHand)
            }))
            .children(self.pad_dragging().then(|| {
                ui::Slider::drag_layer(
                    "sidebar-pad-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.pad_mouse_move(event.position, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.pad_mouse_up(cx);
                    }),
                )
                .cursor(gpui::CursorStyle::Crosshair)
            }))
            // The canvas display drag: the source installs `mousemove` /
            // `mouseup` on `window` for the duration (`CEO.tsx:611-618`), so
            // a drag that leaves the letterboxed rect keeps tracking and the
            // release closes the undo bracket wherever it happens.
            .children(self.canvas_drag.as_ref().map(|drag| {
                let cursor = drag
                    .resize
                    .as_ref()
                    .map_or(gpui::CursorStyle::ClosedHand, |resize| {
                        if resize.dir_x == resize.dir_y {
                            gpui::CursorStyle::ResizeUpLeftDownRight
                        } else {
                            gpui::CursorStyle::ResizeUpRightDownLeft
                        }
                    });
                ui::Slider::drag_layer(
                    "canvas-display-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.canvas_mouse_move(event, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, window, cx| {
                        this.canvas_mouse_up(window, cx);
                    }),
                )
                .cursor(cursor)
            }))
            .children(self.shape_drag.as_ref().map(|drag| {
                ui::Slider::drag_layer(
                    "canvas-shape-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.shape_drag_move(event, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, window, cx| {
                        this.shape_drag_up(window, cx);
                    }),
                )
                .cursor(drag.cursor())
            }))
            // The open `KSelect` menu, painted last of all so it is over the
            // sidebar and the drag layers alike.
            .children(
                (!self.visual_ready() && !matches!(self.state, LoadState::Failed(_))).then(|| {
                    div()
                        .absolute()
                        .top(px(HEADER_HEIGHT))
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                }),
            )
            .children(self.render_scoped_sidebar_menu(cx))
            .children(self.render_toolbar_menu(cx))
            .children(self.render_text_menu(cx))
            .children(self.render_frame_controls(window, cx))
            .children(self.render_add_track_popover(cx))
            .children(self.render_shape_tool_popover(cx))
            .children(self.render_clip_speed_popover(cx))
            .children(self.render_timeline_menu(cx))
            .children(self.render_transition_popover(cx))
            // The config sidebar's sliders take the same layer, for the same
            // reason -- and its release is what closes the undo bracket, so a
            // drag that ends outside the 32px row still records exactly one
            // history entry.
            .children(self.sidebar_dragging().then(|| {
                ui::Slider::drag_layer(
                    "sidebar-slider-drag",
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.sidebar_drag_move(event, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.sidebar_mouse_up(cx);
                    }),
                )
            }))
            .children(self.render_scoped_color_picker(cx))
            .children(self.render_presets_menu(cx))
            .children(self.render_style_presets_menu(cx))
            .children(self.render_preset_dialog(cx))
            .children(self.render_marker_overlays(window, cx))
            .children(self.render_enhance_card())
            // The clips overlays: import menu, record modal, and the card
            // drag's window-wide layer with its floating ghost.
            .children(self.render_clips_overlays(cx))
            .children(self.render_voiceover(layout.timeline_height, cx))
            // Crop mode is a modal: it goes over everything, including the
            // menu above.
            .children(self.render_crop_dialog(cx))
            // ...and its own pointer-capture stand-in over that, which is
            // `trackPointerSession`'s `setPointerCapture` + window listeners
            // (`Cropper.tsx:686-733`).
            .children(
                self.crop
                    .as_ref()
                    .and_then(|state| state.drag.as_ref())
                    .map(|drag| {
                        ui::Slider::drag_layer(
                            "crop-drag",
                            cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                                this.crop_mouse_move(event, window, cx);
                            }),
                            cx.listener(|this, _: &MouseUpEvent, window, cx| {
                                this.crop_mouse_up(window, cx);
                            }),
                        )
                        .cursor(drag.cursor())
                    }),
            )
    }
}

const AUDIO_IMPORT_EXTENSIONS: &[&str] = &["mp3", "wav", "m4a", "ogg", "flac", "aac"];

struct ImportedAudio {
    path: String,
    name: String,
    duration: f64,
}

fn import_audio_file(
    project_path: &std::path::Path,
    source: &std::path::Path,
) -> Result<ImportedAudio, String> {
    let extension = source
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .ok_or_else(|| tr::editor::window::audio_import::no_extension().to_string())?;
    if !AUDIO_IMPORT_EXTENSIONS.contains(&extension.as_str()) {
        return Err(tr::editor::window::audio_import::unsupported(extension));
    }
    if !source.exists() {
        return Err(tr::editor::window::audio_import::not_found(
            source.display(),
        ));
    }
    let display_name = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Audio")
        .to_string();
    let audio_dir = project_path.join("assets").join("audio");
    std::fs::create_dir_all(&audio_dir)
        .map_err(tr::editor::window::audio_import::directory_failed)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dest_name = format!("{stamp}.{extension}");
    let dest = audio_dir.join(&dest_name);
    std::fs::copy(source, &dest).map_err(tr::editor::window::audio_import::copy_failed)?;
    Ok(ImportedAudio {
        path: format!("assets/audio/{dest_name}"),
        name: display_name,
        duration: probe_audio_duration(&dest),
    })
}

fn aspect_ratio_eq(
    left: &Option<cap_project::AspectRatio>,
    right: &Option<cap_project::AspectRatio>,
) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => std::mem::discriminant(left) == std::mem::discriminant(right),
        _ => false,
    }
}

fn non_clip_split_preview(
    kind: TrackKind,
    segment: &timeline::Segment,
    position: f64,
    x: f64,
    secs_per_pixel: f64,
) -> Option<(f64, bool)> {
    let duration = segment.end - segment.start;
    let left = (segment.start - position) / secs_per_pixel;
    let width = duration / secs_per_pixel;
    if width <= 0. {
        return None;
    }
    let local = ((x - left) / width) * duration;
    edits::can_split_segment(kind, segment.start, segment.end, local)
        .then_some((segment.start + local, false))
}

fn split_camera3d_segment(timeline: &mut TimelineConfiguration, index: usize, at: f64) -> bool {
    let Some(segment) = timeline.camera3d_segments.get(index).cloned() else {
        return false;
    };
    let duration = segment.end - segment.start;
    if at < 1.0 || duration - at < 1.0 {
        return false;
    }
    let start_pose = crate::editor_panels::start_pose(&segment);
    let mid_pose = crate::editor_panels::evaluate_pose(&segment, at);
    let end_pose = crate::editor_panels::end_pose(&segment);
    let easing =
        crate::editor_panels::MOTION_EASINGS[crate::editor_panels::motion_easing(&segment)];
    let cut = segment.start + at;

    let mut right = segment.clone();
    right.start = cut;
    right.end = segment.end;
    right.tracks = Default::default();
    crate::editor_panels::set_motion(&mut right, &mid_pose, &end_pose, (easing.2, easing.3));

    let Some(left) = timeline.camera3d_segments.get_mut(index) else {
        return false;
    };
    left.end = cut;
    left.tracks = Default::default();
    crate::editor_panels::set_motion(left, &start_pose, &mid_pose, (easing.2, easing.3));
    timeline.camera3d_segments.insert(index + 1, right);
    true
}

/// Playback frames are drawn without screen enhancement, so with the preview's
/// Enhance toggle on, pausing redraws the frame under the playhead once the
/// engine has stopped. With it off the last playback frame stays, as before.
async fn rerender_paused_frame_enhanced(instance: &EditorInstance, resolution: XY<u32>) {
    let enhanced = instance
        .project_config
        .1
        .borrow()
        .screen_enhancement
        .effective_strength()
        > 0.0;
    if !enhanced {
        return;
    }
    let mut active = instance.playback_watch();
    let stopped = tokio::time::timeout(
        Duration::from_millis(500),
        active.wait_for(|playing| !*playing),
    )
    .await
    .is_ok_and(|result| result.is_ok());
    if !stopped {
        return;
    }
    let frame = instance.state.lock().await.playhead_position;
    request_frame(instance, frame, resolution);
}

/// The instruction that actually produces a picture. `seek_to` and
/// `set_playhead_position` would move the playhead and render nothing --
/// the classic "the editor opened but the canvas is black" bug.
pub fn request_frame(instance: &EditorInstance, frame_number: u32, resolution: XY<u32>) {
    crate::editor_latency::mark(crate::editor_latency::Stage::Demand, frame_number, 0);
    instance
        .preview_tx
        .send_modify(|value| *value = Some((frame_number, EDITOR_PREVIEW_FPS, resolution)));
}

/// Wrap the flume sender the pump drains into an `EditorFrameCallback`.
///
/// The renderer is already latest-wins (it drains its mpsc with `try_recv` and
/// discards all but the newest, `editor.rs:242-312`), so a small bounded
/// channel that drops on a full queue is the right backpressure here.
pub fn make_frame_callback(
    tx: flume::Sender<(EditorFrameOutput, FrameLayout)>,
    stats: Arc<PumpStats>,
) -> cap_editor::EditorFrameCallback {
    Box::new(move |output, layout| {
        stats.rendered.fetch_add(1, Ordering::Relaxed);
        if crate::editor_latency::enabled() {
            let frame_number = match &output {
                EditorFrameOutput::Rgba(frame) => frame.frame_number,
                EditorFrameOutput::Nv12(frame) => frame.frame_number,
                #[cfg(target_os = "macos")]
                EditorFrameOutput::Surface(frame) => frame.frame_number,
            };
            crate::editor_latency::mark(crate::editor_latency::Stage::Rendered, frame_number, 0);
        }
        #[cfg(target_os = "windows")]
        let sent = tx
            .send_timeout((output, layout), Duration::from_millis(100))
            .is_ok();
        #[cfg(not(target_os = "windows"))]
        let sent = tx.try_send((output, layout)).is_ok();

        if !sent {
            stats.dropped.fetch_add(1, Ordering::Relaxed);
        }
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn surface_preview_frame(frame: cap_rendering::SurfaceFrame) -> EditorPreviewFrame {
    let raw = frame.pixel_buffer.as_ref() as *const cidre::cv::PixelBuf as CVPixelBufferRef;
    let pixel_buffer = unsafe { CVPixelBuffer::wrap_under_get_rule(raw) };
    EditorPreviewFrame::Surface(pixel_buffer)
}

/// [`frame_image`], timed. The pump calls this so the CPU conversion's cost is
/// a number rather than a hunch.
pub fn frame_image_timed(frame: &RenderedFrame, stats: &PumpStats) -> Option<Arc<RenderImage>> {
    let started = Instant::now();
    let image = frame_image(frame);
    stats
        .convert_nanos
        .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    stats.convert_samples.fetch_add(1, Ordering::Relaxed);
    image
}

/// `hexToRgb` hands back RGBA bytes; `cap_project::Color` is `[u16; 3]` and
/// the alpha lives on the background source, not on the swatch.
fn hex_to_color(rgba: [u8; 4]) -> cap_project::Color {
    [rgba[0] as u16, rgba[1] as u16, rgba[2] as u16]
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two 10 s recordings: the second at 0..10, then the first held to 14 s
    // (4..14) at output 10..20. A caption tied to the first shows at 18..19.
    // Its handles stop at its piece's edges (10 and 20) and its body slides
    // only within them; an untied caption's drag keeps its bounds.
    #[test]
    fn a_tied_caption_drag_stops_at_its_clip_piece() {
        let durations = [10.0, 10.0];
        let caption = |recording_clip| cap_project::CaptionSegment {
            id: "caption-tied".into(),
            start: 12.0,
            end: 13.0,
            text: "typed".into(),
            words: Vec::new(),
            recording_clip,
        };
        let project = |recording_clip| {
            let mut project = ProjectConfiguration {
                timeline: Some(
                    serde_json::from_value(serde_json::json!({
                        "segments": [
                            { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                            { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 14.0 }
                        ],
                        "zoomSegments": []
                    }))
                    .unwrap(),
                ),
                captions: Some(cap_project::CaptionsData {
                    segments: vec![caption(recording_clip)],
                    source_timed: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            cap_project::synchronize_captions(&mut project, &durations);
            project
        };

        let tied = project(Some(0));
        let item = &tied.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((item.start, item.end), (18.0, 19.0));
        let window = crate::transcription::tied_caption_window(&tied, 0, &durations);
        assert_eq!(window, Some((10.0, 20.0)));
        let window = window.unwrap();

        let free = edits::DragBounds { min: 0., max: 20. };
        let DragKind::TrimStart { bounds, .. } = keep_drag_in_window(
            DragKind::TrimStart {
                start: 18.,
                bounds: edits::DragBounds { min: 0., max: 18.5 },
            },
            window,
        ) else {
            unreachable!()
        };
        assert_eq!((bounds.clamp(4.), bounds.clamp(12.)), (10., 12.));
        let DragKind::TrimEnd { bounds, .. } = keep_drag_in_window(
            DragKind::TrimEnd {
                end: 19.,
                bounds: edits::DragBounds {
                    min: 18.5,
                    max: 30.,
                },
            },
            window,
        ) else {
            unreachable!()
        };
        assert_eq!((bounds.clamp(25.), bounds.clamp(19.5)), (20., 19.5));
        let DragKind::Move { bounds, .. } = keep_drag_in_window(
            DragKind::Move {
                start: 18.,
                end: 19.,
                bounds: edits::DragBounds {
                    min: -18.,
                    max: 11.,
                },
            },
            window,
        ) else {
            unreachable!()
        };
        assert_eq!((bounds.clamp(-12.), bounds.clamp(5.)), (-8., 1.));
        let DragKind::TrimEnd { bounds, .. } = keep_drag_in_window(
            DragKind::TrimEnd {
                end: 19.,
                bounds: free,
            },
            window,
        ) else {
            unreachable!()
        };
        assert_eq!(bounds.max, 20.);

        let untied = project(None);
        assert_eq!(
            crate::transcription::tied_caption_window(&untied, 0, &durations),
            None
        );
    }

    // gpui's test windows have no platform window handle on macOS or Windows.
    #[cfg(target_os = "linux")]
    mod transport_row {
        use super::*;

        struct RowView {
            editor: Entity<EditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for RowView {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let viewport = f32::from(window.viewport_size().width);
                self.editor.update(cx, |editor, cx| {
                    let width = editor.player_width(viewport);
                    div()
                        .w(px(width))
                        .h(px(44.))
                        .flex()
                        .child(editor.render_transport(window, cx))
                })
            }
        }

        #[gpui::test]
        fn the_transport_keeps_clear_of_the_tool_switch(cx: &mut gpui::TestAppContext) {
            let project = tempfile::tempdir().unwrap();
            let path: PathBuf = project.path().into();
            let (_view, cx) = cx.add_window_view(move |window, cx| RowView {
                editor: cx.new(|cx| EditorWindow::new(path.clone(), window, cx)),
                _project: project,
            });
            for width in (1000..=2000).step_by(20) {
                cx.simulate_resize(gpui::size(px(width as f32), px(800.)));
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
                let next = cx.debug_bounds("transport-next").unwrap();
                let tools = cx.debug_bounds("transport-tools").unwrap();
                assert!(
                    next.right() + px(4.) <= tools.left(),
                    "window {width} px: the next button ends at {:?}, the tools start at {:?}",
                    next.right(),
                    tools.left()
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod side_panel {
        use super::*;
        use crate::editor_side_panel::PanelTab;

        struct PanelView {
            editor: Entity<EditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for PanelView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.editor.update(cx, |editor, cx| {
                    div()
                        .size_full()
                        .track_focus(&editor.focus)
                        .on_key_down(cx.listener(EditorWindow::on_ready_key))
                })
            }
        }

        pub(super) fn fixture(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
            cx.update(|cx| {
                crate::session::RecordingSession::init(cx);
            });
            let project = tempfile::tempdir().unwrap();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| window.focus(&editor.focus, cx));
                PanelView {
                    editor,
                    _project: project,
                }
            });
            (view.read_with(cx, |view, _| view.editor.clone()), cx)
        }

        fn flags(
            editor: &Entity<EditorWindow>,
            cx: &mut gpui::VisualTestContext,
        ) -> (PanelTab, bool, bool) {
            editor.read_with(cx, |editor, _| {
                (
                    editor.panel_tab(),
                    editor.transcript.open,
                    editor.clips.open,
                )
            })
        }

        fn switch(editor: &Entity<EditorWindow>, tab: PanelTab, cx: &mut gpui::VisualTestContext) {
            editor.update_in(cx, |editor, window, cx| {
                editor.switch_panel_tab(tab, window, cx);
                // The test view tracks the root's focus; the real transcript
                // panel is a child of it, so keys reach the root either way.
                window.focus(&editor.focus, cx);
            });
        }

        #[gpui::test]
        fn switching_tabs_keeps_the_mode_flags_on_the_active_tab(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
            switch(&editor, PanelTab::Transcript, cx);
            assert_eq!(flags(&editor, cx), (PanelTab::Transcript, true, false));
            switch(&editor, PanelTab::Clips, cx);
            assert_eq!(flags(&editor, cx), (PanelTab::Clips, false, true));
            switch(&editor, PanelTab::Transcript, cx);
            assert_eq!(flags(&editor, cx), (PanelTab::Transcript, true, false));
            switch(&editor, PanelTab::Style, cx);
            assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
        }

        #[gpui::test]
        fn a_tab_switch_stops_a_caption_style_jump(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            let jump = editor.update_in(cx, |editor, window, cx| {
                editor.open_caption_style(window, cx);
                editor.sidebar.caption_style_top.clone()
            });
            // The Captions tab drew its Style block well down the panel.
            jump.set(Some(px(800.)));
            editor.update_in(cx, |editor, window, cx| {
                editor.select_sidebar_tab(0, window, cx)
            });
            // The jump still settling no longer knows a place to scroll to.
            assert_eq!(jump.get(), None);
            editor.read_with(cx, |editor, _| {
                assert!(!Rc::ptr_eq(&jump, &editor.sidebar.caption_style_top));
            });
        }

        #[gpui::test]
        fn responsive_editor_reveals_explicit_tools_in_a_tiled_window(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = fixture(cx);
            cx.simulate_resize(gpui::size(px(512.), px(584.)));
            switch(&editor, PanelTab::Clips, cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.open_clip_voice_eq(0, window, cx);
                assert!(editor.panel_overlay_open);
                assert_eq!(editor.panel_tab(), PanelTab::Style);
                assert_eq!(editor.sidebar.tab, crate::editor_sidebar::SidebarTab::Audio);
                editor.panel_overlay_open = false;
            });
            switch(&editor, PanelTab::Clips, cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.open_audio_picker(0, 0., window, cx);
                assert_eq!(editor.panel_tab(), PanelTab::Style);
                assert!(editor.audio_picker.is_some());
            });
        }

        #[gpui::test]
        fn an_unready_project_only_opens_on_style(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            for tab in [PanelTab::Transcript, PanelTab::Clips] {
                editor.update_in(cx, |editor, window, cx| {
                    editor.set_panel_tab(tab, window, cx)
                });
                assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
            }
        }

        #[gpui::test]
        fn escape_returns_to_style(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            for tab in [PanelTab::Transcript, PanelTab::Clips] {
                switch(&editor, tab, cx);
                assert_eq!(flags(&editor, cx).0, tab);
                cx.simulate_keystrokes("escape");
                assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
                cx.simulate_keystrokes("escape");
                assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
            }
        }

        #[gpui::test]
        fn escape_clears_a_timeline_selection_before_leaving_the_tab(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = fixture(cx);
            switch(&editor, PanelTab::Transcript, cx);
            editor.update(cx, |editor, _| {
                editor.selection = Some(Selection::single(TrackKind::Zoom, 0));
            });
            cx.simulate_keystrokes("escape");
            editor.read_with(cx, |editor, _| {
                assert!(editor.selection.is_none());
                assert_eq!(editor.panel_tab(), PanelTab::Transcript);
            });
            cx.simulate_keystrokes("escape");
            assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
        }

        #[gpui::test]
        fn selecting_a_segment_brings_style_forward(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            let shape = Selection::single(TrackKind::Shape, 0);
            for tab in [PanelTab::Transcript, PanelTab::Clips] {
                switch(&editor, tab, cx);
                editor.update(cx, |editor, cx| {
                    editor.set_selection(Some(shape.clone()), cx);
                });
                cx.run_until_parked();
                assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.selection.as_ref(), Some(&shape));
                });
                editor.update(cx, |editor, cx| editor.set_selection(None, cx));
            }
        }

        #[gpui::test]
        fn reselecting_the_selected_segment_brings_style_forward(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            let shape = Selection::single(TrackKind::Shape, 0);
            editor.update(cx, |editor, cx| {
                editor.set_selection(Some(shape.clone()), cx);
            });
            switch(&editor, PanelTab::Transcript, cx);
            assert_eq!(flags(&editor, cx).0, PanelTab::Transcript);
            editor.update(cx, |editor, cx| {
                editor.set_selection(Some(shape.clone()), cx);
            });
            cx.run_until_parked();
            assert_eq!(flags(&editor, cx), (PanelTab::Style, false, false));
        }

        #[gpui::test]
        fn selecting_a_clip_keeps_the_tab(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            for tab in [PanelTab::Transcript, PanelTab::Clips] {
                switch(&editor, tab, cx);
                editor.update(cx, |editor, cx| {
                    editor.set_selection(Some(Selection::single(TrackKind::Clip, 0)), cx);
                });
                cx.run_until_parked();
                assert_eq!(flags(&editor, cx).0, tab);
                editor.update(cx, |editor, cx| editor.set_selection(None, cx));
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod paused_handoff {
        use super::*;

        fn hand_off(editor: &mut EditorWindow, target: u32) {
            editor.preview_quality = crate::store::EditorPreviewQuality::Half;
            editor.playing = false;
            editor.preparing_presentation = Some(Default::default());
            editor.ordinary_handoff_frame = Some(target);
        }

        #[gpui::test]
        fn finishing_a_paused_handoff_asks_for_the_sharp_redraw(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = super::side_panel::fixture(cx);
            editor.update_in(cx, |editor, window, cx| {
                hand_off(editor, 12);
                assert_eq!(
                    editor.schedule_sharp_preview(Duration::ZERO, cx),
                    SharpPreview::Handoff,
                    "the handoff frame's own request is turned away"
                );
                assert_eq!(
                    editor.finish_ordinary_handoff(12, window, cx),
                    Some(SharpPreview::NoEngine),
                    "once the handoff lands the redraw gets past every handoff guard"
                );
                assert!(editor.ordinary_handoff_frame.is_none());
                assert!(editor.preparing_presentation.is_none());
            });
        }

        #[gpui::test]
        fn a_stale_handoff_target_changes_nothing(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = super::side_panel::fixture(cx);
            editor.update_in(cx, |editor, window, cx| {
                hand_off(editor, 12);
                assert_eq!(editor.finish_ordinary_handoff(13, window, cx), None);
                assert_eq!(editor.ordinary_handoff_frame, Some(12));
                assert!(editor.preparing_presentation.is_some());
            });
        }

        #[gpui::test]
        fn full_gets_the_sharp_redraw_and_quarter_is_drawn_as_chosen(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = super::side_panel::fixture(cx);
            editor.update(cx, |editor, cx| {
                editor.playing = false;
                editor.preview_quality = crate::store::EditorPreviewQuality::Full;
                assert_eq!(
                    editor.schedule_sharp_preview(Duration::ZERO, cx),
                    SharpPreview::NoEngine
                );
                editor.preview_quality = crate::store::EditorPreviewQuality::Quarter;
                assert_eq!(
                    editor.schedule_sharp_preview(Duration::ZERO, cx),
                    SharpPreview::ChosenQuality
                );
            });
        }

        #[gpui::test]
        fn a_committed_adoption_asks_for_the_sharp_redraw_when_paused(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = super::side_panel::fixture(cx);
            editor.update(cx, |editor, cx| {
                editor.preview_quality = crate::store::EditorPreviewQuality::Half;
                editor.playing = false;
                assert_eq!(editor.paused_handoff_done(cx), Some(SharpPreview::NoEngine));
                editor.playing = true;
                assert_eq!(editor.paused_handoff_done(cx), None);
            });
        }
    }

    #[cfg(target_os = "linux")]
    mod canvas_history {
        use super::*;
        use crate::editor_canvas::{
            CanvasDrag, CanvasResize, CanvasSelection, GuideAxis, NormRect, SnapGuide,
            SnapLineKind, SnapTargets,
        };

        struct HistoryView {
            editor: Entity<EditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for HistoryView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.editor.update(cx, |editor, cx| {
                    div()
                        .size_full()
                        .track_focus(&editor.focus)
                        .on_key_down(cx.listener(EditorWindow::on_ready_key))
                })
            }
        }

        fn fixture(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
            let project = tempfile::tempdir().unwrap();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| window.focus(&editor.focus, cx));
                HistoryView {
                    editor,
                    _project: project,
                }
            });
            (view.read_with(cx, |view, _| view.editor.clone()), cx)
        }

        // Start from the active gesture's state without loading a recording or decoder.
        fn active_drag(editor: &mut EditorWindow, moved: bool, resize: bool) {
            let rect = NormRect {
                x: 0.2,
                y: 0.1,
                w: 0.8,
                h: 0.8,
            };
            editor.history.pause();
            editor.canvas_selection = Some(CanvasSelection::Display);
            editor.canvas_drag = Some(CanvasDrag {
                element: CanvasSelection::Display,
                start: rect,
                targets: SnapTargets::default(),
                down: point(px(100.), px(100.)),
                moved,
                resize: resize.then(|| CanvasResize {
                    dir_x: 1,
                    dir_y: 1,
                    output_width: 1000.,
                    output_height: 1000.,
                    camera_manual: None,
                    camera_x: editor.project.camera.position.x.clone(),
                    camera_y: editor.project.camera.position.y.clone(),
                    max_width: 1000.,
                    padding_scale: 1.,
                    even: None,
                    caption_size: 0,
                }),
            });
            editor.canvas_drag_rect = Some(rect);
            editor.canvas_drag_camera_rect = Some(rect);
            editor.canvas_overlay_rect = Some(rect);
            editor.snap_guides = vec![SnapGuide {
                axis: GuideAxis::V,
                pos: 0.5,
                start: 0.,
                end: 1.,
                kind: SnapLineKind::FrameCenter,
            }];
        }

        fn assert_cleared(editor: &EditorWindow) {
            assert!(editor.canvas_drag.is_none());
            assert!(editor.canvas_drag_rect.is_none());
            assert!(editor.canvas_drag_camera_rect.is_none());
            assert!(editor.canvas_overlay_rect.is_none());
            assert!(editor.snap_guides.is_empty());
        }

        #[gpui::test]
        fn undo_the_first_active_canvas_edit(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            editor.update(cx, |editor, _| {
                assert!(!editor.history.can_undo());
                active_drag(editor, true, false);
                editor.project.background.display_position = Some(XY::new(0.6, 0.5));
                editor.history.record(&editor.project);
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert!(editor.project.background.display_position.is_none());
                assert!(editor.history.can_redo());
                assert_cleared(editor);
            });
        }

        #[gpui::test]
        fn undo_active_canvas_gesture_preserves_the_previous_edit(cx: &mut gpui::TestAppContext) {
            for resize in [false, true] {
                let (editor, cx) = fixture(cx);
                editor.update(cx, |editor, _| {
                    editor.project.background.padding = 12.;
                    editor.history.record(&editor.project);
                    active_drag(editor, true, resize);
                    editor.project.background.display_position = Some(XY::new(0.6, 0.5));
                    editor.history.record(&editor.project);
                });
                cx.simulate_keystrokes("ctrl-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.padding, 12.);
                    assert!(editor.project.background.display_position.is_none());
                    assert!(editor.history.can_redo());
                    assert_cleared(editor);
                });
                editor.update_in(cx, |editor, window, cx| editor.canvas_mouse_up(window, cx));
                cx.simulate_keystrokes("ctrl-shift-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(
                        editor.project.background.display_position,
                        Some(XY::new(0.6, 0.5))
                    );
                    assert_cleared(editor);
                });
                editor.update(cx, |editor, _| {
                    editor.project.background.padding = 24.;
                    editor.history.record(&editor.project);
                });
                cx.simulate_keystrokes("ctrl-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.padding, 12.);
                    assert_eq!(
                        editor.project.background.display_position,
                        Some(XY::new(0.6, 0.5))
                    );
                });
            }
        }

        #[gpui::test]
        fn redo_after_a_noop_canvas_gesture_preserves_history(cx: &mut gpui::TestAppContext) {
            for moved in [false, true] {
                let (editor, cx) = fixture(cx);
                editor.update(cx, |editor, _| {
                    editor.project.background.padding = 12.;
                    editor.history.record(&editor.project);
                });
                cx.simulate_keystrokes("cmd-z");
                editor.update(cx, |editor, _| {
                    active_drag(editor, moved, false);
                    if moved {
                        editor.history.record(&editor.project);
                    }
                });
                cx.simulate_keystrokes("cmd-shift-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.padding, 12.);
                    assert_cleared(editor);
                });
                editor.update_in(cx, |editor, window, cx| editor.canvas_mouse_up(window, cx));
                editor.update(cx, |editor, _| {
                    editor.project.background.padding = 24.;
                    editor.history.record(&editor.project);
                });
                cx.simulate_keystrokes("cmd-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.padding, 12.)
                });
            }
        }

        #[gpui::test]
        fn redo_during_a_changed_canvas_gesture_keeps_the_new_edit(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            let initial = editor.read_with(cx, |editor, _| editor.project.background.padding);
            editor.update(cx, |editor, _| {
                editor.project.background.padding = 12.;
                editor.history.record(&editor.project);
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.update(cx, |editor, _| {
                active_drag(editor, true, false);
                editor.project.background.display_position = Some(XY::new(0.6, 0.5));
                editor.history.record(&editor.project);
            });
            cx.simulate_keystrokes("ctrl-y");
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.background.padding, initial);
                assert_eq!(
                    editor.project.background.display_position,
                    Some(XY::new(0.6, 0.5))
                );
                assert!(editor.canvas_drag.is_none());
                assert!(!editor.history.can_redo());
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.background.padding, initial);
                assert!(editor.project.background.display_position.is_none());
                assert_cleared(editor);
            });
        }
    }

    #[cfg(target_os = "linux")]
    mod timeline_history {
        use super::*;

        struct HistoryView {
            editor: Entity<EditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for HistoryView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.editor.update(cx, |editor, cx| {
                    div()
                        .size_full()
                        .track_focus(&editor.focus)
                        .on_key_down(cx.listener(EditorWindow::on_ready_key))
                })
            }
        }

        fn fixture(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
            let project = tempfile::tempdir().unwrap();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| window.focus(&editor.focus, cx));
                HistoryView {
                    editor,
                    _project: project,
                }
            });
            (view.read_with(cx, |view, _| view.editor.clone()), cx)
        }

        fn zoom_segments(editor: &EditorWindow) -> Vec<(f64, f64)> {
            editor
                .project
                .timeline
                .as_ref()
                .map(|timeline| {
                    timeline
                        .zoom_segments
                        .iter()
                        .map(|segment| (segment.start, segment.end))
                        .collect()
                })
                .unwrap_or_default()
        }

        /// One recorded edit that leaves two zoom segments, the second at 6..7.
        fn two_zooms(editor: &mut EditorWindow) {
            editor.project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0}],
                    "zoomSegments": [
                        {"start": 1.0, "end": 2.0, "amount": 1.5, "mode": "auto"},
                        {"start": 6.0, "end": 7.0, "amount": 1.5, "mode": "auto"}
                    ]
                }))
                .unwrap(),
            );
            editor.history.record(&editor.project);
            editor.rebuild_timeline();
        }

        /// The state `begin_segment_drag` leaves for a body drag on zoom `index`.
        fn press_zoom(editor: &mut EditorWindow, index: usize, moved: bool) {
            let (start, end) = zoom_segments(editor)[index];
            editor.history.pause();
            editor.drag = Some(Drag {
                track: TrackKind::Zoom,
                index,
                kind: DragKind::Move {
                    start,
                    end,
                    bounds: DragBounds {
                        min: -10.,
                        max: 10.,
                    },
                },
                down_x: 100.,
                origin_x: moved.then_some(100.),
                moved,
                threshold: 2.,
                selects_on_click: true,
                shift: false,
                multi: false,
                press_time: start,
                paused: true,
            });
        }

        #[gpui::test]
        fn undo_during_a_segment_drag_reverts_that_drag(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            editor.update(cx, |editor, cx| {
                two_zooms(editor);
                press_zoom(editor, 1, true);
                editor.edit_live(
                    TrackKind::Zoom,
                    1,
                    |timeline| edits::move_segment(timeline, TrackKind::Zoom, 1, 4.0, 5.0),
                    cx,
                );
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert!(editor.drag.is_none());
                assert_eq!(zoom_segments(editor), [(1.0, 2.0), (6.0, 7.0)]);
                assert!(editor.history.can_redo());
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.drag_mouse_move(400., true, window, cx);
                editor.drag_mouse_up(window, cx);
            });
            editor.read_with(cx, |editor, _| {
                assert_eq!(zoom_segments(editor), [(1.0, 2.0), (6.0, 7.0)]);
                assert!(editor.history.can_redo());
            });
            cx.simulate_keystrokes("ctrl-shift-z");
            editor.read_with(cx, |editor, _| {
                assert_eq!(zoom_segments(editor), [(1.0, 2.0), (4.0, 5.0)]);
            });
            cx.simulate_keystrokes("ctrl-z ctrl-z");
            editor.read_with(cx, |editor, _| assert!(zoom_segments(editor).is_empty()));
        }

        #[gpui::test]
        fn undo_during_a_press_drops_it_and_undoes_the_last_edit(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            editor.update(cx, |editor, _| {
                two_zooms(editor);
                press_zoom(editor, 1, false);
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert!(editor.drag.is_none());
                assert!(zoom_segments(editor).is_empty());
                assert!(editor.history.can_redo());
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.drag_mouse_move(400., true, window, cx);
                editor.drag_mouse_up(window, cx);
            });
            editor.read_with(cx, |editor, _| {
                assert!(zoom_segments(editor).is_empty());
                assert!(editor.history.can_redo());
                assert!(editor.selection.is_none());
            });
        }

        fn shows_row(editor: &EditorWindow, kind: TrackKind) -> bool {
            editor.timeline.rows.iter().any(|row| row.kind == kind)
        }

        #[gpui::test]
        fn undo_and_redo_bring_caption_and_keyboard_rows_back_with_their_overlay(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = fixture(cx);
            editor.update(cx, |editor, _| {
                editor.project.timeline = Some(
                    serde_json::from_value(serde_json::json!({
                        "segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0}],
                        "zoomSegments": [],
                        "captionSegments": [{"id": "c", "start": 1.0, "end": 2.0, "text": "hi"}],
                        "keyboardSegments": [{"id": "k", "start": 3.0, "end": 4.0, "displayText": "A"}]
                    }))
                    .unwrap(),
                );
                let mut captions = cap_project::CaptionsData::default();
                captions.settings.enabled = true;
                editor.project.captions = Some(captions);
                let mut keyboard = cap_project::KeyboardData::default();
                keyboard.settings.enabled = true;
                editor.project.keyboard = Some(keyboard);
                editor.tracks = TrackLanes::from_project(&editor.project, editor.has_camera);
                editor.history.record(&editor.project);
                editor.rebuild_timeline();
                assert!(shows_row(editor, TrackKind::Caption));
                assert!(shows_row(editor, TrackKind::Keyboard));
            });
            for kind in [TrackKind::Caption, TrackKind::Keyboard] {
                editor.update_in(cx, |editor, window, cx| {
                    editor.delete_single_track(kind, window, cx);
                    // `project_changed` records nothing until a recording loads.
                    editor.history.record(&editor.project);
                    editor.rebuild_timeline();
                });
            }
            editor.read_with(cx, |editor, _| {
                assert!(!shows_row(editor, TrackKind::Caption));
                assert!(!shows_row(editor, TrackKind::Keyboard));
            });

            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert!(editor.project.keyboard.as_ref().unwrap().settings.enabled);
                assert!(shows_row(editor, TrackKind::Keyboard));
                assert!(!shows_row(editor, TrackKind::Caption));
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert!(editor.project.captions.as_ref().unwrap().settings.enabled);
                assert!(shows_row(editor, TrackKind::Caption));
                assert!(shows_row(editor, TrackKind::Keyboard));
            });
            cx.simulate_keystrokes("ctrl-shift-z ctrl-shift-z");
            editor.read_with(cx, |editor, _| {
                assert!(!editor.project.keyboard.as_ref().unwrap().settings.enabled);
                assert!(!shows_row(editor, TrackKind::Caption));
                assert!(!shows_row(editor, TrackKind::Keyboard));
            });
        }

        #[gpui::test]
        fn undo_during_a_lane_reorder_cancels_it(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            editor.update(cx, |editor, _| {
                two_zooms(editor);
                editor.history.pause();
                editor.lane_reorder = Some(LaneReorder {
                    source: TrackRow {
                        kind: TrackKind::Text,
                        lane: 1,
                    },
                    target_index: 0,
                    down_x: 0.,
                    down_y: 0.,
                    pointer_x: 0.,
                    pointer_y: 0.,
                    dragging: true,
                    paused: true,
                    autoscroll_pending: false,
                });
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert!(editor.lane_reorder.is_none());
                assert!(zoom_segments(editor).is_empty());
            });
            editor.update(cx, |editor, _| {
                editor.project.background.padding = 12.;
                editor.history.record(&editor.project);
                assert!(!editor.history.can_redo(), "history is no longer paused");
            });
        }
    }

    /// A 0.6.1 log: the user deleted the clip under the playhead, the
    /// timeline shrank to before it, and every preview request past the new
    /// end found no segment. The playhead goes back to the end instead.
    #[test]
    fn a_shortened_timeline_brings_the_playhead_back_to_its_end() {
        assert_eq!(playhead_past_end(10.0, 4.0), Some(4.0));
        assert_eq!(playhead_past_end(2.0, 4.0), None);
        assert_eq!(playhead_past_end(4.0, 4.0), None);
        assert_eq!(playhead_past_end(3.0, 0.0), None);
    }

    /// An editor window holds its project against deletion from the library
    /// for as long as it has it open. Giving up the engine, which closing,
    /// reloading and the editor's own Delete all do first, lets go.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn an_open_editor_holds_its_project_until_it_gives_up_its_engine(
        cx: &mut gpui::TestAppContext,
    ) {
        let library = tempfile::tempdir().unwrap();
        let dirs = [library.path().to_path_buf()];
        let project_path = library.path().join("open.cap");
        std::fs::create_dir(&project_path).unwrap();
        let meta = project_path.join("recording-meta.json");
        std::fs::write(&meta, b"{}").unwrap();
        let opened = project_path.canonicalize().unwrap();
        let held = crate::library::ProjectOpenInEditor::begin(&opened).unwrap();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            let mut editor = EditorWindow::new(opened.clone(), window, cx);
            editor.hold_project(held);
            editor
        });

        assert_eq!(
            crate::library::delete_recording_directory_in(&dirs, &project_path),
            Err(tr::dialog::delete_recording::open_in_editor().to_string())
        );
        assert!(meta.is_file());

        editor.update_in(cx, |editor, _, _| assert!(editor.take_instance().is_none()));
        assert_eq!(
            crate::library::delete_recording_directory_in(&dirs, &project_path),
            Ok(())
        );
        assert!(!project_path.exists());
    }

    /// An automation's Apply preset waits for an editor still loading its
    /// project instead of reporting success for a preset it never applied.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn an_automation_preset_waits_for_the_editor_to_load(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        let config = serde_json::to_value(ProjectConfiguration::default()).unwrap();
        let result = editor.update_in(cx, |editor, window, cx| {
            editor.apply_preset_config(&config, window, cx)
        });
        assert_eq!(result, Err(crate::automation::EDITOR_LOADING.to_string()));
        assert!(!project.path().join("project-config.json").exists());
    }

    /// An arrow held in the crop dialog keeps nudging every frame until its
    /// key-up. A window that loses focus mid-hold (Cmd-Tab) never gets that
    /// key-up, so deactivation has to release the keys itself.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn deactivating_the_window_releases_a_held_crop_nudge(cx: &mut gpui::TestAppContext) {
        use crate::editor_crop::{CropBounds, CropState};

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, window, cx| {
            window.activate_window();
            editor.crop = Some(CropState::new(
                (1920, 1080),
                (401., 226.),
                CropBounds::new(100., 50., 100., 50.),
            ));
            editor.crop.as_mut().unwrap().keys.keys.insert("right");
            editor.start_crop_ticker(window, cx);
        });
        let start = editor.read_with(cx, |editor, _| editor.crop.as_ref().unwrap().raw.x);
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        let held = editor.read_with(cx, |editor, _| editor.crop.as_ref().unwrap().raw.x);
        assert!(held > start, "the held arrow nudges while focused");

        cx.deactivate_window();
        let released = editor.read_with(cx, |editor, _| editor.crop.as_ref().unwrap().raw.x);
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let crop = editor.crop.as_ref().unwrap();
            assert!(crop.keys.keys.is_empty());
            assert_eq!(
                crop.raw.x, released,
                "no nudges after the window lost focus"
            );
        });
        drop(project);
    }

    #[cfg(target_os = "linux")]
    mod boundary_navigation {
        use super::*;

        struct KeyboardView {
            editor: Entity<EditorWindow>,
            check_readiness: bool,
            _project: tempfile::TempDir,
        }

        impl Render for KeyboardView {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::for_window(window, cx, false);
                let check_readiness = self.check_readiness;
                self.editor.update(cx, |editor, cx| {
                    div()
                        .size_full()
                        .track_focus(&editor.focus)
                        .on_key_down(cx.listener(move |editor, event, window, cx| {
                            if check_readiness {
                                editor.on_key(event, window, cx);
                            } else {
                                editor.on_ready_key(event, window, cx);
                            }
                        }))
                        .on_key_up(cx.listener(|editor, event: &gpui::KeyUpEvent, _, cx| {
                            editor.crop_key_up(event, cx);
                        }))
                        .child(ui::TextInput::plain(&theme, "name", &editor.name_input))
                })
            }
        }

        // The ready-handler fixture bypasses media loading; the gated fixture separately
        // checks that a loading project cannot issue transport commands.
        fn fixture(
            cx: &mut gpui::TestAppContext,
            check_readiness: bool,
        ) -> (
            Entity<EditorWindow>,
            TransportDriver,
            &mut gpui::VisualTestContext,
        ) {
            let project = tempfile::tempdir().unwrap();
            let (handle, driver, _) = transport();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                ui::bind_text_input_keys(cx);
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| {
                    editor.transport = Some(handle);
                    editor.total = 30.;
                    editor.name_input.update(cx, |input, cx| {
                        input.set_disabled(false, cx);
                        input.set_text("Recording", cx);
                    });
                    window.focus(&editor.focus, cx);
                });
                KeyboardView {
                    editor,
                    check_readiness,
                    _project: project,
                }
            });
            let editor = view.read_with(cx, |view, _| view.editor.clone());
            (editor, driver, cx)
        }

        fn desired(driver: &TransportDriver) -> Desired {
            *driver.desired.lock().unwrap()
        }

        #[gpui::test]
        fn boundary_keys_pause_and_seek_the_existing_transport(cx: &mut gpui::TestAppContext) {
            let (editor, driver, cx) = fixture(cx, false);
            for (key, seconds) in [("up", 0.), ("down", 30.), ("home", 0.), ("end", 30.)] {
                editor.update(cx, |editor, _| {
                    editor.playing = true;
                    editor.view.playing = true;
                    editor.playhead = 12.;
                    editor.view.preview_time = Some(12.);
                    editor.scene_preview_time = Some(12.);
                    editor.transport.as_ref().unwrap().play_from(720);
                });
                let generation = desired(&driver).seek_gen;
                cx.simulate_keystrokes(key);
                let requested = desired(&driver);
                assert_eq!(requested.seek, Some((seconds * 60.) as u32), "{key}");
                assert_eq!(requested.seek_gen, generation + 1, "{key}");
                assert!(!requested.playing, "{key}");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.playhead, seconds, "{key}");
                    assert_eq!(editor.view.playhead, seconds, "{key}");
                    assert_eq!(editor.preview_or_playhead(), seconds, "{key}");
                    assert!(editor.view.preview_time.is_none(), "{key}");
                    assert!(editor.scene_preview_time.is_none(), "{key}");
                    assert!(!editor.playing && !editor.view.playing, "{key}");
                });
            }
        }

        #[gpui::test]
        fn boundary_keys_preserve_input_menu_and_canvas_ownership(cx: &mut gpui::TestAppContext) {
            let (editor, driver, cx) = fixture(cx, false);
            let initial = desired(&driver);
            let (input, focus) = editor.read_with(cx, |editor, cx| {
                (
                    editor.name_input.read(cx).focus_handle(),
                    editor.focus.clone(),
                )
            });
            cx.update(|window, cx| window.focus(&input, cx));
            cx.simulate_keystrokes("up down home end");
            assert_eq!(desired(&driver), initial);

            cx.update(|window, cx| window.focus(&focus, cx));
            editor.update(cx, |editor, _| {
                editor.sidebar.menu = open_sidebar_menu_for_test(
                    crate::editor_tabs::SidebarMenu::BackgroundCornerStyle,
                );
            });
            cx.simulate_keystrokes("up down home end");
            assert_eq!(desired(&driver), initial);
            editor.read_with(cx, |editor, _| {
                assert_eq!(
                    editor.sidebar.menu.as_ref().unwrap().state.highlighted,
                    Some(1)
                );
            });

            editor.update(cx, |editor, _| {
                editor.sidebar.menu = None;
                editor.canvas_selection = Some(crate::editor_canvas::CanvasSelection::Text(99));
            });
            cx.simulate_keystrokes("up down home end");
            assert_eq!(desired(&driver), initial);

            editor.update(cx, |editor, _| {
                editor.canvas_selection = None;
                editor.crop = Some(crate::editor_crop::CropState::new(
                    (640, 480),
                    (802., 602.),
                    crate::editor_crop::CROP_ZERO,
                ));
            });
            cx.simulate_keystrokes("home end");
            assert_eq!(desired(&driver), initial);

            editor.update(cx, |editor, _| {
                editor.crop = None;
                editor.camera3d_picker = true;
            });
            cx.simulate_keystrokes("up down home end");
            assert_eq!(desired(&driver), initial);
        }

        #[gpui::test]
        fn boundary_keys_ignore_modifiers_and_repeats(cx: &mut gpui::TestAppContext) {
            let (_, driver, cx) = fixture(cx, false);
            let initial = desired(&driver);
            cx.simulate_keystrokes("shift-up ctrl-down alt-home cmd-end");
            for key in ["up", "down", "home", "end"] {
                let keystroke = gpui::Keystroke::parse(key).unwrap();
                cx.simulate_event(gpui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: true,
                    prefer_character_input: false,
                });
                let mut modified = keystroke;
                modified.modifiers.function = true;
                cx.simulate_event(gpui::KeyDownEvent {
                    keystroke: modified,
                    is_held: false,
                    prefer_character_input: false,
                });
            }
            assert_eq!(desired(&driver), initial);
        }

        #[gpui::test]
        fn boundary_keys_wait_for_a_ready_editor(cx: &mut gpui::TestAppContext) {
            let (_, driver, cx) = fixture(cx, true);
            let initial = desired(&driver);
            cx.simulate_keystrokes("up down home end");
            assert_eq!(desired(&driver), initial);
        }
    }

    #[cfg(target_os = "linux")]
    fn field_text(
        editor: &Entity<EditorWindow>,
        key: crate::editor_panels::FieldKey,
        cx: &mut gpui::VisualTestContext,
    ) -> String {
        editor.read_with(cx, |editor, cx| {
            editor.field(key).unwrap().read(cx).text().to_string()
        })
    }

    #[cfg(target_os = "linux")]
    fn set_caption_timeline(editor: &mut EditorWindow, captions: &[(&str, f64, f64)]) {
        editor.project.timeline = Some(TimelineConfiguration {
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
            segments: Vec::new(),
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: captions
                .iter()
                .map(|(id, start, end)| {
                    serde_json::from_value(serde_json::json!({
                        "id": id,
                        "start": start,
                        "end": end,
                        "text": format!("caption {id}"),
                    }))
                    .unwrap()
                })
                .collect(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            camera3d_segments: Vec::new(),
        });
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "manual preset menu repaint benchmark"]
    fn benchmark_presets_menu_repaint(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("benchmark".into(), window, cx);
            editor.presets_menu = None;
        });
        let config = crate::presets::preset_config(&ProjectConfiguration::default());
        for count in [5, 50] {
            let store = crate::presets::PresetsStore {
                presets: (0..count)
                    .map(|index| crate::presets::PresetEntry {
                        name: format!("Preset {index}"),
                        config: config.clone(),
                    })
                    .collect(),
                default: Some(count - 1),
            };
            editor.update_in(cx, |editor, _, _| {
                editor.presets_menu = Some(PresetsMenu {
                    origin: point(px(0.), px(0.)),
                    store: store.clone(),
                    submenu: None,
                    scroll: gpui::ScrollHandle::new(),
                    current_look: None,
                });
            });
            let mut samples = Vec::new();
            for _ in 0..32 {
                cx.draw(
                    point(px(0.), px(0.)),
                    gpui::size(px(800.), px(600.)),
                    |_, cx| {
                        editor.update(cx, |editor, cx| {
                            let started = std::time::Instant::now();
                            for _ in 0..10 {
                                drop(std::hint::black_box(editor.render_presets_menu(cx)));
                            }
                            samples.push(started.elapsed().as_secs_f64() * 1_000_000. / 10.);
                        });
                        div()
                    },
                );
            }
            samples.remove(0);
            samples.sort_by(f64::total_cmp);
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.presets_menu.as_ref().unwrap().store, store);
            });
            println!(
                "presets={count} config_bytes={} samples=31 repaints_per_sample=10 median_us={:.3}",
                serde_json::to_vec(&config).unwrap().len(),
                samples[samples.len() / 2]
            );
        }
    }

    /// The style-edit scope swaps the overridden configuration into
    /// `self.project`; controls built inside it must borrow that project
    /// instead of cloning it once per slider. Pin both halves: the override is
    /// visible while the scope is active, and the base project comes back
    /// (with a clone) once it ends.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn style_controls_borrow_the_scoped_project(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, _window, _cx| {
            let mut config = editor.project.clone();
            config.timeline = Some(cap_project::TimelineConfiguration {
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                style_segments: vec![cap_project::StyleSegment {
                    overrides: cap_project::StyleOverrides {
                        background: Some(cap_project::BackgroundConfiguration {
                            padding: 77.5,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            });
            editor.project = config;
            editor.sidebar.style_target = Some((0, crate::editor_sidebar::StyleGroup::Background));
            let base_padding = editor.project.background.padding;

            editor.with_style_controls(|editor| {
                assert_eq!(editor.project.background.padding, 77.5);
                let scoped = editor.style_control_project();
                assert!(matches!(&scoped, std::borrow::Cow::Borrowed(_)));
                assert_eq!(scoped.background.padding, 77.5);
            });

            assert_eq!(editor.project.background.padding, base_padding);
            // Outside the scope the method still owns the override for the
            // control builders; only the base project itself is restored.
            let restored = editor.style_control_project();
            assert!(matches!(&restored, std::borrow::Cow::Owned(_)));
            assert_eq!(restored.background.padding, 77.5);
        });
    }

    /// Closed style popovers render on every redraw; they must not copy the
    /// project to find out there is nothing to draw.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn closed_style_popovers_do_not_copy_the_project(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, _window, cx| {
            let mut config = editor.project.clone();
            config.timeline = Some(cap_project::TimelineConfiguration {
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                style_segments: vec![cap_project::StyleSegment {
                    overrides: cap_project::StyleOverrides {
                        background: Some(cap_project::BackgroundConfiguration {
                            padding: 77.5,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            });
            editor.project = config;
            editor.sidebar.style_target = Some((0, crate::editor_sidebar::StyleGroup::Background));
            editor.sidebar.menu = None;
            editor.sidebar.color_picker = None;

            crate::editor_sidebar::STYLE_PROJECT_CLONES.with(|clones| clones.set(0));
            assert!(editor.render_scoped_sidebar_menu(cx).is_none());
            assert!(editor.render_scoped_color_picker(cx).is_none());
            assert_eq!(
                crate::editor_sidebar::STYLE_PROJECT_CLONES.with(std::cell::Cell::get),
                0
            );
            assert!(matches!(
                editor.style_control_project(),
                std::borrow::Cow::Owned(_)
            ));
        });
    }

    /// Manual A/B benchmark for the style-edit scope. Run with:
    /// `cargo test -p cap-desktop-gpui --bin cap-gpui -- --ignored benchmark_style_control_repaint --nocapture`
    #[cfg(target_os = "linux")]
    #[gpui::test]
    #[ignore = "manual style-control repaint benchmark"]
    fn benchmark_style_control_repaint(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, _window, _cx| {
            let mut config = editor.project.clone();
            config.timeline = Some(cap_project::TimelineConfiguration {
                segments: vec![cap_project::TimelineSegment::default(); 2_000],
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                style_segments: vec![cap_project::StyleSegment {
                    overrides: cap_project::StyleOverrides {
                        background: Some(cap_project::BackgroundConfiguration {
                            padding: 77.5,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            });
            editor.project = config;
            editor.sidebar.style_target = Some((0, crate::editor_sidebar::StyleGroup::Background));
            editor.sidebar.tab = crate::editor_sidebar::SidebarTab::Background;
        });

        let mut samples = Vec::new();
        for _ in 0..32 {
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(800.), px(600.)),
                |_, cx| {
                    editor.update(cx, |editor, cx| {
                        let started = std::time::Instant::now();
                        for _ in 0..10 {
                            drop(std::hint::black_box(editor.with_style_controls(|editor| {
                                editor.render_sidebar(cx).into_any_element()
                            })));
                        }
                        samples.push(started.elapsed().as_secs_f64() * 1_000_000. / 10.);
                    });
                    div()
                },
            );
        }
        samples.remove(0);
        samples.sort_by(f64::total_cmp);
        println!(
            "style_controls timeline_segments=2000 samples=31 repaints_per_sample=10 median_us={:.3}",
            samples[samples.len() / 2]
        );
    }

    #[test]
    fn auto_zoom_loads_clicks_without_losing_take_indices() {
        let root =
            std::env::temp_dir().join(format!("cap-auto-zoom-clicks-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let click = cap_project::CursorClickEvent {
            active_modifiers: vec!["Shift".into()],
            cursor_num: 1,
            cursor_id: "pointer".into(),
            time_ms: 4000.0,
            down: true,
        };
        let events = cap_project::CursorEvents {
            clicks: vec![click.clone()],
            moves: vec![cap_project::CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: "arrow".into(),
                time_ms: 4000.0,
                x: 0.5,
                y: 0.5,
            }],
        };
        std::fs::write(
            root.join("cursor.json"),
            serde_json::to_vec(&events).unwrap(),
        )
        .unwrap();
        std::fs::write(root.join("broken.json"), b"{\"clicks\":[").unwrap();
        let display = serde_json::json!({ "path": "display.mp4", "fps": 30 });
        let meta_path = root.join("recording-meta.json");
        std::fs::write(
            &meta_path,
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "Auto zoom test", "platform": "MacOS",
                "segments": [
                    { "display": display },
                    { "display": display, "cursor": "missing.json" },
                    { "display": display, "cursor": "broken.json" },
                    { "display": display, "cursor": "cursor.json" }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            load_recording_clicks(&root),
            vec![vec![], vec![], vec![], vec![click.clone()]]
        );
        std::fs::write(
            &meta_path,
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "Auto zoom test", "platform": "MacOS",
                "display": display, "cursor": "cursor.json"
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(load_recording_clicks(&root), vec![vec![click]]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_zooms_start_at_the_zoom_amount_settings_shows() {
        let settings = tempfile::tempdir().unwrap();
        let store = settings.path().join("store");
        for (contents, expected) in [
            (r#"{ "general_settings": {} }"#, 2.0),
            (
                r#"{ "general_settings": { "defaultZoomAmount": null } }"#,
                2.0,
            ),
            (
                r#"{ "general_settings": { "defaultZoomAmount": 2.5 } }"#,
                2.5,
            ),
        ] {
            std::fs::write(&store, contents).unwrap();
            crate::store::set_test_tauri_store_path(Some(store.clone()));
            let shown = crate::store::GeneralSettings::load().new_zoom_amount();
            let amount = new_zoom_amount(cap_project::auto_zoom::AUTO_ZOOM_VERSION);
            crate::store::set_test_tauri_store_path(None);
            assert_eq!(f64::from(shown), expected, "{contents}");
            assert_eq!(amount, expected, "{contents}");
        }
    }

    #[test]
    #[ignore = "set CAP_AUTO_ZOOM_BENCH_PROJECT to a disposable recording bundle"]
    fn auto_zoom_click_loading_benchmark() {
        let path = PathBuf::from(std::env::var_os("CAP_AUTO_ZOOM_BENCH_PROJECT").unwrap());
        let meta = RecordingMeta::load_for_project(&path).unwrap();
        let RecordingMetaInner::Studio(studio) = &meta.inner else {
            panic!("benchmark requires a Studio recording");
        };
        let full_events = || match &**studio {
            StudioRecordingMeta::SingleSegment { segment } => {
                let mut events = segment
                    .cursor
                    .as_ref()
                    .map_or_else(cap_project::CursorEvents::default, |cursor| {
                        cap_project::CursorEvents::load_from_file(&meta.path(cursor)).unwrap()
                    });
                studio.stabilize_cursor_shapes(None, &mut events);
                vec![events.clicks]
            }
            StudioRecordingMeta::MultipleSegments { inner } => inner
                .segments
                .iter()
                .map(|segment| segment.cursor_events(&meta).clicks)
                .collect(),
        };
        let times = |clips: Vec<Vec<cap_project::CursorClickEvent>>| {
            clips
                .into_iter()
                .map(|clicks| {
                    clicks
                        .into_iter()
                        .map(|click| click.time_ms)
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(times(full_events()), times(load_recording_clicks(&path)));
        for round in 0..7 {
            for full in if round % 2 == 0 {
                [true, false]
            } else {
                [false, true]
            } {
                let start = std::time::Instant::now();
                let clicks = if full {
                    full_events()
                } else {
                    load_recording_clicks(&path)
                };
                std::hint::black_box(&clicks);
                println!(
                    "round={round} full_events={full} elapsed_ms={:.3}",
                    start.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
    }

    #[test]
    fn importing_short_audio_keeps_source_and_probes_copied_duration() {
        let root = std::env::temp_dir().join(format!(
            "cap-gpui-short-audio-import-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("short.wav");
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&32_036_u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&8_000_u32.to_le_bytes());
        wav.extend_from_slice(&16_000_u32.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&32_000_u32.to_le_bytes());
        wav.resize(32_044, 0);
        std::fs::write(&source, &wav).unwrap();
        let project = root.join("project.cap");
        let imported = import_audio_file(&project, &source).unwrap();
        assert!((imported.duration - 2.0).abs() < 0.001);
        assert_eq!(imported.name, "short");
        assert_eq!(std::fs::read(&source).unwrap(), wav);
        assert_eq!(std::fs::read(project.join(imported.path)).unwrap(), wav);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn add_track_tray_and_tiles_animate_in_sequence_and_settle() {
        let total = ADD_TRACK_TRAY_ANIMATION.as_millis() as f32;
        let at = |ms: f32| ms / total;
        let near = |value: f32, target: f32| (value - target).abs() < 1e-3;

        assert!(near(add_track_tray_progress(0.), 0.));
        assert!(add_track_tray_progress(at(100.)) > 0.6);
        assert!(near(add_track_tray_progress(at(ADD_TRACK_TRAY_IN_MS)), 1.));
        assert!(near(add_track_tray_progress(1.), 1.));

        let last = ADD_TRACK_OPTIONS.len() - 1;
        assert!(near(add_track_tile_progress(0., 0), 0.));
        assert!(near(
            add_track_tile_progress(at(ADD_TRACK_TILE_DELAY_MS), 0),
            0.
        ));
        assert!(add_track_tile_progress(at(ADD_TRACK_TILE_DELAY_MS + 100.), 0) > 0.5);
        assert!(
            near(
                add_track_tile_progress(at(ADD_TRACK_TILE_DELAY_MS + 100.), last),
                0.
            ),
            "the last tile must still be waiting while the first is halfway in"
        );
        let overshoot = (0..=100)
            .map(|step| add_track_tile_progress(at(ADD_TRACK_TILE_DELAY_MS + step as f32 * 3.2), 0))
            .fold(0f32, f32::max);
        assert!(overshoot > 1.05 && overshoot < 1.2, "{overshoot}");
        assert!(near(add_track_tile_progress(1., last), 1.));
        assert!(
            ADD_TRACK_TILE_DELAY_MS
                + last as f32 * ADD_TRACK_TILE_STAGGER_MS
                + ADD_TRACK_TILE_IN_MS
                <= total
        );
    }

    #[test]
    fn non_clip_split_preview_respects_track_limits_in_scrolled_timelines() {
        let segment = timeline::Segment {
            start: 10.,
            end: 14.,
            lane: 0,
            detail: timeline::SegmentDetail::Zoom {
                amount: 2.,
                automatic: false,
            },
        };
        for (kind, near_edge, middle) in [
            (TrackKind::Zoom, 0.75, 1.),
            (TrackKind::ThreeD, 0.75, 1.),
            (TrackKind::Audio, 0.4, 0.5),
            (TrackKind::Caption, 0.4, 0.5),
            (TrackKind::Keyboard, 0.2, 0.4),
        ] {
            for (local, valid) in [
                (near_edge, false),
                (middle, true),
                (2., true),
                (4. - middle, true),
                (4. - near_edge, false),
            ] {
                let time = segment.start + local;
                let preview = non_clip_split_preview(kind, &segment, 8., (time - 8.) / 0.25, 0.25);
                assert_eq!(
                    preview,
                    valid.then_some((time, false)),
                    "{kind:?} at {local}"
                );
            }
        }
    }

    fn project_with_spoken_caption() -> ProjectConfiguration {
        let words = vec![
            cap_project::CaptionWord {
                text: "hello".into(),
                start: 1.0,
                end: 2.0,
            },
            cap_project::CaptionWord {
                text: "world".into(),
                start: 3.0,
                end: 4.0,
            },
        ];
        let track = cap_project::CaptionTrackSegment {
            projected_clip: None,
            display_offsets: None,
            cleared_word_times: Vec::new(),
            split_word_times: Vec::new(),
            id: "spoken".into(),
            start: 1.0,
            end: 4.0,
            text: "hello world".into(),
            words: words.clone(),
            fade_duration_override: None,
            linger_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
        };
        ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![cap_project::TimelineSegment {
                    recording_clip: 0,
                    start: 0.0,
                    end: 10.0,
                    timescale: 1.0,
                    name: None,
                    speed_audio_mode: None,
                    hide_cursor: None,
                    voice_eq: None,
                    volume: None,
                }],
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: vec![track],
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                camera3d_segments: Vec::new(),
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
            }),
            captions: Some(cap_project::CaptionsData {
                segments: vec![cap_project::CaptionSegment {
                    id: "spoken".into(),
                    start: 1.0,
                    end: 4.0,
                    text: "hello world".into(),
                    words,
                    recording_clip: None,
                }],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn moving_a_caption_past_another_keeps_the_moved_caption_selected(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_path_buf();
        let (editor, cx) =
            cx.add_window_view(move |window, cx| EditorWindow::new(path.clone(), window, cx));
        editor.update(cx, |editor, _| {
            editor.project = project_with_spoken_caption();
            editor.clip_display_durations = vec![10.];
            let captions = &mut editor.project.captions.as_mut().unwrap().segments;
            let mut other = captions[0].clone();
            other.id = "other".into();
            other.start += 3.;
            other.end += 3.;
            for word in &mut other.words {
                word.start += 3.;
                word.end += 3.;
            }
            captions.push(other);
            editor.synchronize_caption_track(true);
            editor.selection = Some(Selection::single(TrackKind::Caption, 0));
            let track = &mut editor.project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (6., 9.);
            assert!(editor.project.save_caption_display_timing(0, &[10.]));
            editor.synchronize_caption_track(false);
            assert_eq!(
                editor.selection,
                Some(Selection::single(TrackKind::Caption, 1))
            );
            assert_eq!(
                editor.project.timeline.as_ref().unwrap().caption_segments[1].id,
                "spoken"
            );
        });
    }

    fn replace_caption_text(project: &mut ProjectConfiguration, text: &str) {
        project.timeline.as_mut().unwrap().caption_segments[0].text = text.into();
        crate::transcription::write_caption_edit_to_source(project, 0, &[10.]);
        cap_project::synchronize_captions(project, &[10.]);
    }

    fn reload_caption_project(project: &ProjectConfiguration) -> ProjectConfiguration {
        let mut loaded = serde_json::from_str(&serde_json::to_string(project).unwrap()).unwrap();
        cap_project::synchronize_captions(&mut loaded, &[10.]);
        loaded
    }

    #[test]
    fn clearing_a_split_caption_keeps_the_silence_between_pieces() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let bounds = |project: &ProjectConfiguration| {
            project
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .iter()
                .map(|track| (track.start, track.end))
                .collect::<Vec<_>>()
        };
        let expected = [(2., 4.), (6., 8.)];
        assert_eq!(bounds(&project), expected);
        for text in ["", "new words"] {
            replace_caption_text(&mut project, text);
            assert_eq!(bounds(&project), expected);
            project = reload_caption_project(&project);
            assert_eq!(bounds(&project), expected);
        }
    }

    fn cleared_split_caption(speed: f64, span: (f64, f64), clip_end: f64) -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words[1].start = 2.;
        source.words[1].end = 3.;
        source.end = 3.;
        project.timeline.as_mut().unwrap().segments[0].timescale = speed;
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = span;
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = clip_end;
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2. / speed,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        reload_caption_project(&project)
    }

    #[test]
    fn clearing_split_captions_keeps_the_shared_stretch_on_restore() {
        let mut loaded = cleared_split_caption(1., (5., 9.), 8.);
        for (duration, middle, end) in [(8., 6.5, 8.), (10., 7., 9.)] {
            loaded.timeline.as_mut().unwrap().segments[1].end = duration;
            cap_project::synchronize_captions(&mut loaded, &[10.]);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 2);
            assert_eq!((tracks[0].start, tracks[0].end), (5., middle));
            assert_eq!((tracks[1].start, tracks[1].end), (middle, end));
        }
    }

    #[test]
    fn cutting_a_capped_caption_limits_only_the_highlight() {
        for split in [true, false] {
            let mut project = project_with_spoken_caption();
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.words.truncate(1);
            source.words[0].end = 6.;
            source.end = 6.;
            source.text = "hello".into();
            cap_project::synchronize_captions(&mut project, &[10.]);
            if split {
                assert!(split_caption_segment(&mut project, 0, 1.25, &[10.]));
            } else {
                prepare_caption_trim(&project, 0, 2.25, &[10.], edits::TrimSide::Start)
                    .unwrap()
                    .apply(&mut project)
                    .unwrap();
            }
            let loaded = reload_caption_project(&project);
            let words = crate::transcript::model::flatten_words(loaded.captions.as_ref().unwrap());
            let word = words.last().unwrap();
            assert_eq!((word.start, word.end), (2.25, 6.));
            let track = loaded
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .last()
                .unwrap();
            assert_eq!((track.start, track.end), (2.25, 3.5));
        }
    }

    #[test]
    fn splitting_a_stretched_word_keeps_its_limit_when_the_selected_clip_slows() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].end = 3.;
        source.end = 3.;
        source.text = "hello".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().caption_segments[0].end = 3.5;
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(split_caption_segment(&mut project, 0, 1.25, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].timescale = 0.5;
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
        assert_eq!((tracks[1].start, tracks[1].end), (4., 6.));
    }

    #[test]
    fn splitting_after_a_trim_in_silence_preserves_the_visible_span() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.recording_clip = Some(0);
        source.start = 4.;
        source.end = 10.;
        (source.words[0].start, source.words[0].end) = (4., 5.);
        (source.words[1].start, source.words[1].end) = (8., 10.);
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 9.5);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(project.trim_clip_bounds(0, 6., 10.));
        let mut project = reload_caption_project(&project);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (1., 3.5));
        assert!(split_caption_segment(&mut project, 0, 1.25, &[10.]));
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (1., 2.25));
        assert_eq!((tracks[1].start, tracks[1].end), (2.25, 3.5));
    }

    #[test]
    fn splitting_uses_the_longest_word_after_fullscreen_holds() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words[0].end = 3.;
        source.words[1].start = 4.;
        source.words[1].end = 5.;
        source.end = 5.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().caption_segments[0].end = 6.;
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().text_segments.push(
            serde_json::from_value(
                serde_json::json!({"start":4.5,"end":6.5,"layout":"fullscreen"}),
            )
            .unwrap(),
        );
        let mut project = reload_caption_project(&project);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (1., 7.));
        assert!(split_caption_segment(&mut project, 0, 3.25, &[10.]));
        let mut loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (1., 4.25));
        assert_eq!((tracks[1].start, tracks[1].end), (4.25, 7.));
        loaded.timeline.as_mut().unwrap().text_segments.clear();
        let restored = reload_caption_project(&loaded);
        let tracks = &restored.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (1., 5.0625));
        assert_eq!((tracks[1].start, tracks[1].end), (5.0625, 6.));
    }

    #[test]
    fn splitting_a_caption_limits_only_the_visible_words_of_a_trimmed_copy() {
        for recording_clip in [None, Some(0)] {
            let mut project = project_with_spoken_caption();
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.recording_clip = recording_clip;
            source.words[0].end = 3.;
            source.words[1].start = 4.;
            source.words[1].end = 5.;
            source.end = 5.;
            let clips = &mut project.timeline.as_mut().unwrap().segments;
            clips.push(clips[0].clone());
            cap_project::synchronize_captions(&mut project, &[10.]);
            project.timeline.as_mut().unwrap().caption_segments[1].end = 16.;
            assert!(project.save_caption_display_timing(1, &[10.]));
            assert!(project.trim_clip_bounds(1, 3.5, 10.));
            project.timeline.as_mut().unwrap().segments[1].timescale = 0.5;
            let mut project = reload_caption_project(&project);
            let copy = &project.timeline.as_ref().unwrap().caption_segments[1];
            assert_eq!((copy.start, copy.end), (11.75, 14.));
            assert!(split_caption_segment(&mut project, 0, 3.5, &[10.]));
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[2].start, tracks[2].end), (11.75, 12.875));
            assert_eq!((tracks[3].start, tracks[3].end), (12.875, 14.));

            let mut restored = loaded;
            assert!(restored.trim_clip_bounds(1, 0., 10.));
            let restored = reload_caption_project(&restored);
            let tracks = &restored.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[2].start, tracks[2].end), (12., 19.));
            assert_eq!((tracks[3].start, tracks[3].end), (19., 20.));
        }
    }

    #[test]
    fn splitting_a_caption_clamps_a_tied_copy_before_limiting_its_stretch() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].start = 4.;
        source.words[0].end = 6.;
        source.start = 4.;
        source.end = 6.;
        source.text = "hello".into();
        source.recording_clip = Some(0);
        let clips = &mut project.timeline.as_mut().unwrap().segments;
        clips.push(clips[0].clone());
        cap_project::synchronize_captions(&mut project, &[10.]);
        let copy = &mut project.timeline.as_mut().unwrap().caption_segments[1];
        (copy.start, copy.end) = (11., 13.5);
        assert!(project.save_caption_display_timing(1, &[10.]));
        assert!(project.trim_clip_bounds(1, 3.5, 10.));
        project.timeline.as_mut().unwrap().segments[1].timescale = 0.5;
        let mut project = reload_caption_project(&project);
        let copy = &project.timeline.as_ref().unwrap().caption_segments[1];
        assert_eq!((copy.start, copy.end), (10., 12.5));
        assert!(split_caption_segment(&mut project, 0, 1., &[10.]));
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[2].start, tracks[2].end), (10., 11.25));
        assert_eq!((tracks[3].start, tracks[3].end), (11.25, 12.5));
    }

    #[test]
    fn splitting_a_word_keeps_the_duration_limit_on_a_slowed_duplicate() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].end = 3.;
        source.end = 3.;
        source.text = "hello".into();
        let clips = &mut project.timeline.as_mut().unwrap().segments;
        clips.push(clips[0].clone());
        cap_project::synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().caption_segments[1].end = 13.5;
        assert!(project.save_caption_display_timing(1, &[10.]));
        project.timeline.as_mut().unwrap().segments[1].timescale = 0.5;
        let project = reload_caption_project(&project);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[1].end,
            16.
        );
        for hidden in [false, true] {
            let mut project = project.clone();
            if hidden {
                assert!(project.trim_clip_bounds(1, 0., 0.5));
                project = reload_caption_project(&project);
            }
            assert!(split_caption_segment(&mut project, 0, 1., &[10.]));
            if hidden {
                assert!(project.trim_clip_bounds(1, 0., 10.));
            }
            let mut loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 4);
            assert_eq!((tracks[2].start, tracks[2].end), (12., 14.));
            assert_eq!((tracks[3].start, tracks[3].end), (14., 16.));
            loaded.timeline.as_mut().unwrap().segments[1].timescale = 1.;
            let restored = reload_caption_project(&loaded);
            let tracks = &restored.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[2].start, tracks[2].end), (11., 12.25));
            assert_eq!((tracks[3].start, tracks[3].end), (12.25, 13.5));
        }
    }

    #[test]
    fn splitting_a_caption_preserves_both_halves_of_a_visible_or_hidden_duplicate() {
        for (hidden, end, expected) in [
            (true, 15., [(12., 13.), (14., 15.)]),
            (true, 18., [(12., 14.), (16., 18.)]),
            (false, 18., [(12., 14.), (16., 18.)]),
        ] {
            let mut project = project_with_spoken_caption();
            let clips = &mut project.timeline.as_mut().unwrap().segments;
            clips.push(clips[0].clone());
            cap_project::synchronize_captions(&mut project, &[10.]);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[1];
            (track.start, track.end) = (12., end);
            assert!(project.save_caption_display_timing(1, &[10.]));
            if hidden {
                assert!(project.trim_clip_bounds(1, 0., 0.5));
            }
            let mut project = reload_caption_project(&project);
            assert!(split_caption_segment(&mut project, 0, 1.5, &[10.]));
            let mut project = reload_caption_project(&project);
            if hidden {
                assert!(project.trim_clip_bounds(1, 0., 10.));
            }
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 4);
            assert_eq!((tracks[0].start, tracks[0].end), (1., 2.));
            assert_eq!((tracks[1].start, tracks[1].end), (3., 4.));
            assert_eq!((tracks[2].start, tracks[2].end), expected[0]);
            assert_eq!((tracks[3].start, tracks[3].end), expected[1]);
            assert!(loaded.trimmed_captions.is_empty());
        }
    }

    #[test]
    fn splitting_the_first_caption_keeps_a_later_clips_move() {
        let mut project = project_with_spoken_caption();
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let right = &mut project.timeline.as_mut().unwrap().caption_segments[1];
        (right.start, right.end) = (4., 5.);
        assert!(project.save_caption_display_timing(1, &[10.]));
        assert!(split_caption_segment(&mut project, 0, 0.5, &[10.]));
        let loaded = reload_caption_project(&project);
        let right = loaded
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .last()
            .unwrap();
        assert_eq!((right.start, right.end), (4., 5.));
    }

    fn stretched_caption_split_at_pause() -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        project
    }

    #[test]
    fn deleting_the_first_clip_ripples_the_stretched_caption_without_rescaling() {
        let mut project = stretched_caption_split_at_pause();
        assert!(edits::delete_clip_segments(
            project.timeline.as_mut().unwrap(),
            &[0]
        ));
        let loaded = reload_caption_project(&project);
        let remaining = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((remaining.start, remaining.end), (3.5, 5.5));
    }

    #[test]
    fn moving_a_caption_does_not_retime_a_slower_neighbor() {
        let mut project = stretched_caption_split_at_pause();
        project.timeline.as_mut().unwrap().segments[1].timescale = 0.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        let tracks = &mut project.timeline.as_mut().unwrap().caption_segments;
        assert_eq!((tracks[1].start, tracks[1].end), (6.5, 9.));
        (tracks[0].start, tracks[0].end) = (2.25, 4.25);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let loaded = reload_caption_project(&project);
        let right = &loaded.timeline.as_ref().unwrap().caption_segments[1];
        assert_eq!((right.start, right.end), (6.5, 9.));
    }

    #[test]
    fn extending_a_caption_outside_the_saved_stretch_keeps_the_last_offset() {
        let mut project = stretched_caption_split_at_pause();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.push(cap_project::CaptionWord {
            text: "again".into(),
            start: 5.,
            end: 6.,
        });
        source.end = 6.;
        source.text.push_str(" again");
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[1].end = 4.;
        timeline.segments.push(cap_project::TimelineSegment {
            start: 7.,
            end: 17.,
            ..timeline.segments[1].clone()
        });
        cap_project::synchronize_captions(&mut project, &[20.]);
        let first = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (first.start, first.end) = (2.25, 4.25);
        assert!(project.save_caption_display_timing(0, &[20.]));
        project.timeline.as_mut().unwrap().segments[1].end = 6.;
        cap_project::synchronize_captions(&mut project, &[20.]);
        let last = &project.timeline.as_ref().unwrap().caption_segments[1];
        assert_eq!((last.start, last.end), (6., 10.));
    }

    fn stretched_caption_in_three_clips() -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.insert(
            1,
            cap_project::CaptionWord {
                text: "wide".into(),
                start: 2.,
                end: 3.,
            },
        );
        source.text = "hello wide world".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        for (index, at) in [(0, 2.), (1, 3.)] {
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                at,
                Some(index)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
        }
        project
    }

    #[test]
    fn deleting_a_middle_clip_keeps_the_previous_caption_end() {
        for cut in [false, true] {
            let mut project = stretched_caption_in_three_clips();
            project.timeline.as_mut().unwrap().segments[2].end = 8.;
            cap_project::synchronize_captions(&mut project, &[10.]);
            let timeline = project.timeline.as_mut().unwrap();
            if cut {
                assert_eq!(
                    edits::cut_clip_range(timeline, 1, 0., 1.),
                    edits::RangeCut::Applied
                );
            } else {
                assert!(edits::delete_clip_segments(timeline, &[1]));
            }
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
            assert_eq!((tracks[1].start, tracks[1].end), (5., 7.));
        }
    }

    #[test]
    fn merging_an_edited_middle_piece_keeps_its_outer_edge() {
        let mut project = stretched_caption_in_three_clips();
        let middle = &mut project.timeline.as_mut().unwrap().caption_segments[1];
        (middle.start, middle.end) = (3., 4.);
        assert!(project.save_caption_display_timing(1, &[10.]));
        assert_eq!(
            edits::merge_clip_segments(
                project.timeline.as_mut().unwrap(),
                0,
                edits::ClipMergeDirection::Next
            ),
            Some(0)
        );
        cap_project::synchronize_captions(&mut project, &[10.]);
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
        assert_eq!((tracks[1].start, tracks[1].end), (6., 8.));
    }

    #[test]
    fn deleting_the_moved_piece_ripples_the_visible_neighbor() {
        let mut project = cleared_split_caption(1., (5., 9.), 8.);
        replace_caption_text(&mut project, "hello world");
        let first = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (first.start, first.end) = (4., 5.5);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(edits::delete_clip_segments(
            project.timeline.as_mut().unwrap(),
            &[0]
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].start, tracks[0].end), (4.5, 6.));
        let mut restored = loaded;
        for (end, expected) in [(8.5, (4.75, 6.5)), (10., (5., 7.)), (8., (4.5, 6.))] {
            restored.timeline.as_mut().unwrap().segments[0].end = end;
            restored = reload_caption_project(&restored);
            let track = &restored.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
        }
    }

    #[test]
    fn merging_different_stretches_keeps_the_last_caption_unchanged() {
        for blank in [false, true] {
            let mut project = moved_slowed_piece(blank, 1, (3., 4.5));
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                7.,
                Some(1)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let last = &project.timeline.as_ref().unwrap().caption_segments[2];
            assert_eq!((last.start, last.end), (7.25, 8.5));
            assert_eq!(
                edits::merge_clip_segments(
                    project.timeline.as_mut().unwrap(),
                    0,
                    edits::ClipMergeDirection::Next
                ),
                Some(0)
            );
            cap_project::synchronize_captions(&mut project, &[10.]);
            let loaded = reload_caption_project(&project);
            let last = &loaded.timeline.as_ref().unwrap().caption_segments[1];
            assert_eq!((last.start, last.end), (7.25, 8.5));
        }
    }

    fn moved_slowed_piece(blank: bool, index: usize, span: (f64, f64)) -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        project.captions.as_mut().unwrap().segments[0].words[0].end = 3.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().caption_segments[0].end = 4.75;
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            3.,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        if blank {
            replace_caption_text(&mut project, "");
        }
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[index];
        (track.start, track.end) = span;
        assert!(project.save_caption_display_timing(index, &[10.]));
        for clip in &mut project.timeline.as_mut().unwrap().segments {
            clip.timescale = 0.5;
        }
        reload_caption_project(&project)
    }

    #[test]
    fn the_moved_blank_piece_keeps_its_word_limit() {
        let project = moved_slowed_piece(true, 0, (2., 4.5));
        let first = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((first.start, first.end), (3., 7.));
    }

    #[test]
    fn splitting_the_moved_piece_keeps_its_own_stretch() {
        for blank in [false, true] {
            let mut project = moved_slowed_piece(blank, 0, (2., 4.5));
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                4.,
                Some(0)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[0].start, tracks[0].end), (3., 5.));
            assert_eq!((tracks[1].start, tracks[1].end), (5., 7.));
            assert_eq!((tracks[2].start, tracks[2].end), (6., 8.));
            let mut moved = loaded;
            let middle = &mut moved.timeline.as_mut().unwrap().caption_segments[1];
            (middle.start, middle.end) = (5.5, 7.5);
            assert!(moved.save_caption_display_timing(1, &[10.]));
            let moved = reload_caption_project(&moved);
            let tracks = &moved.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[0].start, tracks[0].end), (3., 5.));
            assert_eq!((tracks[1].start, tracks[1].end), (5.5, 7.5));
            assert_eq!((tracks[2].start, tracks[2].end), (6., 8.));
            assert!(edits::delete_clip_segments(
                project.timeline.as_mut().unwrap(),
                &[2]
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[0].start, tracks[0].end), (3., 4.5));
            assert_eq!((tracks[1].start, tracks[1].end), (4.5, 6.));
        }
    }

    #[test]
    fn clearing_a_split_caption_at_a_rounded_project_edge_keeps_the_audio_fallback() {
        let loaded = cleared_split_caption(1.5, (4., 6.), 6.);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].end as f32, 2. / 1.5);
        assert_eq!(tracks[1].end, 2.);
    }

    #[test]
    fn clearing_a_caption_beyond_the_project_keeps_its_saved_move() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.end = 2.;
        source.text = "hello".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (7., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 6.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        let mut loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (1., 2.));
        loaded.timeline.as_mut().unwrap().segments[0].end = 10.;
        cap_project::synchronize_captions(&mut loaded, &[10.]);
        replace_caption_text(&mut loaded, "hello");
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (7., 8.));
    }

    #[test]
    fn clearing_a_slowed_caption_keeps_the_word_limited_span() {
        for start in [1., 3.] {
            let mut project = project_with_spoken_caption();
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.start = start;
            source.words.remove(0);
            source.text = "world".into();
            cap_project::synchronize_captions(&mut project, &[10.]);
            project.timeline.as_mut().unwrap().caption_segments[0].end = 5.5;
            assert!(project.save_caption_display_timing(0, &[10.]));
            project.timeline.as_mut().unwrap().segments[0].timescale = 0.5;
            cap_project::synchronize_captions(&mut project, &[10.]);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (6., 8.5));
            replace_caption_text(&mut project, "");
            let mut loaded = reload_caption_project(&project);
            for current in [&project, &loaded] {
                let track = &current.timeline.as_ref().unwrap().caption_segments[0];
                assert_eq!((track.start, track.end), (6., 8.5));
            }
            replace_caption_text(&mut loaded, "world");
            let word = &loaded.captions.as_ref().unwrap().segments[0].words[0];
            assert_eq!((word.start, word.end), (3., 4.));
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (6., 8.5));
        }
    }

    #[test]
    fn replacing_a_caption_word_at_a_rounded_join_stays_in_its_clip() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.text = "hello".into();
        source.end = 2.;
        let timeline = project.timeline.as_mut().unwrap();
        let mut lead = timeline.segments[0].clone();
        lead.recording_clip = 1;
        lead.end = 100.;
        let mut after = timeline.segments[0].clone();
        after.start = 2.;
        timeline.segments[0].end = 2.;
        timeline.segments[0].timescale = 1.5;
        timeline.segments.insert(0, lead);
        timeline.segments.push(after);
        let durations = [10., 100.];
        cap_project::synchronize_captions(&mut project, &durations);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        assert!(track.end > 100. + 2. / 1.5);
        track.text = "two words".into();
        crate::transcription::write_caption_edit_to_source(&mut project, 0, &durations);
        cap_project::synchronize_captions(&mut project, &durations);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "spoken");
        assert_eq!(tracks[0].text, "two words");
        let words = &project.captions.as_ref().unwrap().segments[0].words;
        assert_eq!((words[0].start, words[1].end), (1., 2.));
    }

    #[test]
    fn trimmed_caption_replacements_fit_the_visible_audio() {
        for text in ["hello world again", "two words"] {
            let mut project = project_with_spoken_caption();
            project.timeline.as_mut().unwrap().segments[0].end = 2.5;
            cap_project::synchronize_captions(&mut project, &[10.]);
            replace_caption_text(&mut project, text);
            let loaded = reload_caption_project(&project);
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!(track.text, text);
            assert_eq!((track.start, track.end), (1., 2.));
        }
    }

    #[test]
    fn moving_a_blank_multiword_caption_keeps_its_duration() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 5.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        replace_caption_text(&mut project, "");
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (3., 6.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let mut loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (3., 6.));
        replace_caption_text(&mut loaded, "two words");
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (3., 6.));
    }

    #[test]
    fn blank_caption_without_saved_offsets_can_be_moved_after_reload() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.clear();
        source.text.clear();
        let mut project = reload_caption_project(&project);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        assert!(track.display_offsets.is_none());
        (track.start, track.end) = (3., 5.);
        if !project.save_caption_display_timing(0, &[10.]) {
            crate::transcription::write_caption_edit_to_source(&mut project, 0, &[10.]);
        }
        let loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (3., 5.));
    }

    #[test]
    fn clearing_a_trimmed_caption_preserves_the_stretch_on_restore() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let timeline = project.timeline.as_mut().unwrap();
        let later = timeline.segments[0].clone();
        assert_eq!(
            edits::cut_clip_range(timeline, 0, 2.5, 10.),
            edits::RangeCut::Applied
        );
        timeline
            .segments
            .push(cap_project::TimelineSegment { start: 5., ..later });
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        let mut loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (2., 4.));
        loaded.timeline.as_mut().unwrap().segments[0].end = 5.;
        cap_project::synchronize_captions(&mut loaded, &[10.]);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (2., 8.));
    }

    #[test]
    fn clearing_a_caption_at_the_project_edge_preserves_the_unclamped_end() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.remove(0);
        source.text = "world".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (6., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 7.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        let mut loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (6., 7.5));
        replace_caption_text(&mut loaded, "world");
        loaded.timeline.as_mut().unwrap().segments[0].end = 10.;
        cap_project::synchronize_captions(&mut loaded, &[10.]);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (6., 8.));
    }

    #[test]
    fn clearing_a_trimmed_caption_preserves_the_visible_word_bounds() {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        let mut later = timeline.segments[0].clone();
        later.start = 5.;
        timeline.segments[0].end = 2.5;
        timeline.segments.push(later);
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (3., 4.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        for text in ["", "new words"] {
            replace_caption_text(&mut project, text);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (3., 4.));
        }
    }

    #[test]
    fn a_blank_caption_keeps_its_move_through_splits_trims_and_retyping() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 5.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        replace_caption_text(&mut project, "");
        let mut trimmed = project.clone();
        assert_eq!(
            edits::cut_clip_range(trimmed.timeline.as_mut().unwrap(), 0, 2.5, 10.),
            edits::RangeCut::Applied
        );
        cap_project::synchronize_captions(&mut trimmed, &[10.]);
        let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (2., 2.5));

        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let tracks = &mut project.timeline.as_mut().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (2., 3.5));
        assert_eq!((tracks[1].start, tracks[1].end), (3.5, 5.));
        (tracks[0].start, tracks[0].end) = (1., 2.5);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project = serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "new words");
        let source = &project.captions.as_ref().unwrap().segments[0];
        assert_eq!((source.start, source.end), (1., 4.));
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].text, "new");
        assert_eq!(tracks[1].text, "words");
        assert_eq!((tracks[1].start, tracks[1].end), (3.5, 5.));
    }

    #[test]
    fn caption_cut_uses_the_visible_span_after_shortening_the_project() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (6., 9.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 7.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        let (_, head, tail) = caption_cut_parts(&project, 0, 6.75, &[10.]).unwrap();
        assert_eq!((head.end, tail.start), (2.5, 2.5));
    }

    #[test]
    fn splitting_a_shortened_recording_keeps_the_original_caption_window() {
        let mut project = project_with_spoken_caption();
        project.captions.as_mut().unwrap().segments[0].recording_clip = Some(0);
        project.timeline.as_mut().unwrap().caption_segments[0].end = 7.;
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 5.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        let words = project.timeline.as_ref().unwrap().caption_segments[0]
            .words
            .clone();
        for (index, cut) in [(0, 2.5), (1, 2.8)] {
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                cut,
                Some(index)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let tracks = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks[0].words[0].end, words[0].end);
            assert_eq!(tracks[1].words[0].start, words[1].start);
        }
    }

    #[test]
    fn splitting_a_slowed_caption_keeps_the_whole_word_limit() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].end = 3.;
        source.end = 3.;
        source.text = "hello".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        for (shift, clip_end, expected_end) in [(0., 10., 6.), (1., 3.25, 6.5)] {
            let mut project = project.clone();
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (1. + shift, 3.5 + shift);
            assert!(project.save_caption_display_timing(0, &[10.]));
            let clip = &mut project.timeline.as_mut().unwrap().segments[0];
            clip.timescale = 0.5;
            clip.end = clip_end;
            cap_project::synchronize_captions(&mut project, &[10.]);
            assert_eq!(
                project.timeline.as_ref().unwrap().caption_segments[0].end,
                expected_end
            );
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                4.,
                Some(0)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let check_bounds = |project: &ProjectConfiguration, start: f64, end: f64| {
                let tracks = &project.timeline.as_ref().unwrap().caption_segments;
                let middle = (start + end) / 2.;
                assert_eq!(tracks.len(), 2);
                assert_eq!((tracks[0].start, tracks[0].end), (start, middle));
                assert_eq!((tracks[1].start, tracks[1].end), (middle, end));
            };
            check_bounds(&project, 2. + shift, expected_end);
            replace_caption_text(&mut project, "");
            let tracks = &project.timeline.as_ref().unwrap().caption_segments;
            assert!(
                tracks
                    .iter()
                    .all(|track| track.words.is_empty() && track.text.is_empty())
            );
            check_bounds(&project, 2. + shift, expected_end);
            let mut loaded = reload_caption_project(&project);
            check_bounds(&loaded, 2. + shift, expected_end);
            loaded.timeline.as_mut().unwrap().segments[1].end = 10.;
            cap_project::synchronize_captions(&mut loaded, &[10.]);
            check_bounds(&loaded, 2. + shift, 6. + shift);
            let mut restored = loaded.clone();
            for clip in &mut restored.timeline.as_mut().unwrap().segments {
                clip.timescale = 1.;
            }
            cap_project::synchronize_captions(&mut restored, &[10.]);
            check_bounds(&restored, 1. + shift, 3.5 + shift);
            replace_caption_text(&mut restored, "hello");
            check_bounds(&restored, 1. + shift, 3.5 + shift);
            let tracks = &restored.timeline.as_ref().unwrap().caption_segments;
            assert!(
                tracks
                    .iter()
                    .all(|track| track.cleared_word_times.is_empty())
            );
            replace_caption_text(&mut loaded, "hello");
            check_bounds(&loaded, 2. + shift, 6. + shift);
        }
    }

    fn cleared_stretched_word(end: f32, display: (f64, f64), split: bool) -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].end = end;
        source.end = end;
        source.text = "hello".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = display;
        assert!(project.save_caption_display_timing(0, &[10.]));
        if split {
            project.timeline.as_mut().unwrap().segments[0].timescale = 0.5;
            cap_project::synchronize_captions(&mut project, &[10.]);
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                4.,
                Some(0)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
        }
        replace_caption_text(&mut project, "");
        reload_caption_project(&project)
    }

    #[test]
    fn splitting_and_trimming_a_cleared_caption_keep_the_playhead_boundary() {
        let project = cleared_stretched_word(2., (2., 4.), false);
        let mut split = project.clone();
        assert!(split_caption_segment(&mut split, 0, 1., &[10.]));
        let loaded = reload_caption_project(&split);
        let pieces = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(pieces.len(), 2);
        assert_eq!((pieces[0].start, pieces[0].end), (2., 3.));
        assert_eq!((pieces[1].start, pieces[1].end), (3., 4.));
        for (side, expected) in [
            (edits::TrimSide::Start, (3., 4.)),
            (edits::TrimSide::End, (2., 3.)),
        ] {
            let mut trimmed = project.clone();
            let trim = prepare_caption_trim(&trimmed, 0, 3., &[10.], side).unwrap();
            trim.apply(&mut trimmed).unwrap();
            let loaded = reload_caption_project(&trimmed);
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
        }
    }

    #[test]
    fn moving_one_cleared_piece_preserves_the_other_pieces_limited_span() {
        for (index, moved, untouched) in [(1, (5., 7.), (2., 4.)), (0, (1., 3.), (4., 6.))] {
            let mut project = cleared_stretched_word(3., (1., 3.5), true);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[index];
            (track.start, track.end) = moved;
            assert!(project.save_caption_display_timing(index, &[10.]));
            let loaded = reload_caption_project(&project);
            let pieces = &loaded.timeline.as_ref().unwrap().caption_segments;
            let other = &pieces[1 - index];
            assert_eq!((other.start, other.end), untouched);
            assert_eq!((pieces[index].start, pieces[index].end), moved);
        }
    }

    #[test]
    fn clearing_a_slowed_split_caption_clamps_the_start_before_limiting_the_word() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].start = 4.;
        source.words[0].end = 6.;
        source.start = 4.;
        source.end = 6.;
        source.text = "hello".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (1., 3.5);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let clip = &mut project.timeline.as_mut().unwrap().segments[0];
        clip.start = 3.5;
        clip.timescale = 0.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            3.,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let bounds = |p: &ProjectConfiguration| {
            let tracks = &p.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 2);
            [
                (tracks[0].start, tracks[0].end),
                (tracks[1].start, tracks[1].end),
            ]
        };
        let expected = [(0., 1.25), (1.25, 2.5)];
        assert_eq!(bounds(&project), expected);
        replace_caption_text(&mut project, "");
        assert_eq!(bounds(&project), expected);
        let mut loaded = reload_caption_project(&project);
        assert_eq!(bounds(&loaded), expected);
        replace_caption_text(&mut loaded, "hello");
        assert_eq!(bounds(&loaded), expected);
    }

    #[test]
    fn splitting_before_a_rounded_word_start_keeps_the_previous_word_end() {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].end = 20.;
        let track = &mut timeline.caption_segments[0];
        (track.start, track.end) = (10., 15.);
        assert!(project.save_caption_display_timing(0, &[20.]));
        let words = project.timeline.as_ref().unwrap().caption_segments[0]
            .words
            .clone();
        for time in [2.9999999, 3., 2.0000001] {
            let mut split = project.clone();
            assert!(edits::split_clip_segment(
                split.timeline.as_mut().unwrap(),
                time,
                Some(0)
            ));
            cap_project::synchronize_captions(&mut split, &[20.]);
            let tracks = &split.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks[0].words[0].end, words[0].end);
            assert_eq!(tracks[1].words[0].start, words[1].start);
            split.timeline.as_mut().unwrap().caption_segments[1].end += 0.1;
            assert!(split.save_caption_display_timing(1, &[20.]));
            cap_project::synchronize_captions(&mut split, &[20.]);
            assert_eq!(
                split.timeline.as_ref().unwrap().caption_segments[0].words[0].end,
                words[0].end
            );
        }
    }

    #[test]
    fn cutting_silence_keeps_the_clamped_words_on_their_audio() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (6., 9.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 7.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert_eq!(
            edits::cut_clip_range(project.timeline.as_mut().unwrap(), 0, 2.25, 2.75),
            edits::RangeCut::Applied
        );
        for (duration, head, tail) in [(7.5, 6.5, (6.5, 7.)), (10., 7., (7.5, 8.5))] {
            project.timeline.as_mut().unwrap().segments[1].end = duration;
            cap_project::synchronize_captions(&mut project, &[10.]);
            let tracks = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[0].start, tracks[0].end), (6., head));
            assert_eq!((tracks[1].start, tracks[1].end), tail);
            let mut moved = project.clone();
            let right = &mut moved.timeline.as_mut().unwrap().caption_segments[1];
            right.start -= 0.1;
            right.end -= 0.1;
            assert!(moved.save_caption_display_timing(1, &[10.]));
            let loaded = reload_caption_project(&moved);
            let first = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((first.start, first.end), (6., head));
        }
    }

    #[test]
    fn retrimming_a_merged_caption_keeps_the_stretch_at_fractional_speed() {
        let mut project = project_with_spoken_caption();
        project.captions.as_mut().unwrap().segments[0].words[0].end = 1.75;
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].timescale = 1.25;
        assert!(edits::split_clip_segment(timeline, 2., Some(0)));
        cap_project::synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().caption_segments[0].end += 0.5;
        assert!(project.save_caption_display_timing(0, &[10.]));
        for reload in [false, true] {
            let mut edited = if reload {
                reload_caption_project(&project)
            } else {
                project.clone()
            };
            let timeline = edited.timeline.as_mut().unwrap();
            assert_eq!(
                edits::cut_clip_range(timeline, 0, 1.2, 2.),
                edits::RangeCut::Applied
            );
            cap_project::synchronize_captions(&mut edited, &[10.]);
            edited.timeline.as_mut().unwrap().segments[0].end = 2.5;
            cap_project::synchronize_captions(&mut edited, &[10.]);
            assert_eq!(
                edits::merge_clip_segments(
                    edited.timeline.as_mut().unwrap(),
                    0,
                    edits::ClipMergeDirection::Next
                ),
                Some(0)
            );
            let mut merged = reload_caption_project(&edited);
            let timeline = merged.timeline.as_mut().unwrap();
            assert_eq!(timeline.caption_segments[0].end as f32, 3.2);
            assert_eq!(
                edits::cut_clip_range(timeline, 0, 2., 8.),
                edits::RangeCut::Applied
            );
            let restored = reload_caption_project(&merged);
            assert_eq!(
                restored.timeline.as_ref().unwrap().caption_segments[0].end as f32,
                1.9
            );
        }
    }

    #[test]
    fn merging_a_trimmed_piece_preserves_the_visible_and_saved_end() {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        assert!(edits::split_clip_segment(timeline, 2.5, Some(0)));
        assert!(edits::split_clip_segment(timeline, 6., Some(1)));
        cap_project::synchronize_captions(&mut project, &[10.]);
        for start in [1., 0.5] {
            let mut project = project.clone();
            if start != 1. {
                project.timeline.as_mut().unwrap().caption_segments[0].start = start;
                assert!(project.save_caption_display_timing(0, &[10.]));
            }
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[1];
            (track.start, track.end) = (4., 6.);
            assert!(project.save_caption_display_timing(1, &[10.]));
            assert_eq!(
                edits::cut_clip_range(project.timeline.as_mut().unwrap(), 1, 1., 3.5),
                edits::RangeCut::Applied
            );
            cap_project::synchronize_captions(&mut project, &[10.]);
            let timeline = project.timeline.as_mut().unwrap();
            assert_eq!(timeline.caption_segments[1].end, 5.);
            assert_eq!(
                edits::merge_clip_segments(timeline, 0, edits::ClipMergeDirection::Next),
                Some(0)
            );
            let mut reopened: ProjectConfiguration =
                serde_json::from_value(serde_json::to_value(&project).unwrap()).unwrap();
            for (end, expected) in [(3.5, 5.), (4., 6.)] {
                reopened.timeline.as_mut().unwrap().segments[0].end = end;
                cap_project::synchronize_captions(&mut reopened, &[10.]);
                let track = &reopened.timeline.as_ref().unwrap().caption_segments[0];
                assert_eq!((track.start, track.end), (start, expected));
            }
        }
    }

    #[test]
    fn a_split_just_inside_the_next_word_preserves_caption_timing() {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].end = 20.;
        let track = &mut timeline.caption_segments[0];
        (track.start, track.end) = (10., 16.);
        assert!(project.save_caption_display_timing(0, &[20.]));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            3.0000002,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[20.]);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks[0].words[0].end, 12.);
    }

    #[test]
    fn splitting_a_clip_uses_the_clamped_caption_after_project_shortening() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (6., 9.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 7.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 2);
        assert_eq!((tracks[0].start, tracks[0].end), (6., 6.5));
        assert_eq!((tracks[1].start, tracks[1].end), (7., 7.5));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            3.5,
            Some(1)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert_eq!(
            edits::merge_clip_segments(
                project.timeline.as_mut().unwrap(),
                1,
                edits::ClipMergeDirection::Next
            ),
            Some(1)
        );
        cap_project::synchronize_captions(&mut project, &[10.]);
        let merged = &project.timeline.as_ref().unwrap().caption_segments[1];
        assert_eq!((merged.start, merged.end), (7., 7.5));
        let mut reopened: ProjectConfiguration =
            serde_json::from_value(serde_json::to_value(&project).unwrap()).unwrap();
        for (duration, head_end, tail_start, tail_end) in [
            (7.5, 6.5, 7., 7.5),
            (8.25, 6.75, 7.5, 8.25),
            (10., 7., 8., 9.),
        ] {
            reopened.timeline.as_mut().unwrap().segments[1].end = duration;
            cap_project::synchronize_captions(&mut reopened, &[10.]);
            let tracks = &reopened.timeline.as_ref().unwrap().caption_segments;
            assert_eq!((tracks[0].start, tracks[0].end), (6., head_end));
            assert_eq!((tracks[1].start, tracks[1].end), (tail_start, tail_end));
        }
    }

    #[test]
    fn a_middle_cut_interpolates_the_surviving_edge_of_a_stretched_caption() {
        for (start, end, clip, expected) in [(0.5, 1.5, 1, (2., 7.)), (3.5, 5., 0, (2., 7.))] {
            let mut project = project_with_spoken_caption();
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (2., 8.);
            assert!(project.save_caption_display_timing(0, &[10.]));
            assert_eq!(
                edits::cut_clip_range(project.timeline.as_mut().unwrap(), 0, start, end),
                edits::RangeCut::Applied
            );
            cap_project::synchronize_captions(&mut project, &[10.]);
            let tracks = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 1);
            let track = &tracks[0];
            assert_eq!(track.display_offsets.unwrap().clip_index, clip);
            assert_eq!((track.start, track.end), expected);
        }
    }

    #[test]
    fn cutting_through_the_display_time_keeps_an_edit_on_surviving_audio() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (5., 6.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert_eq!(
            edits::cut_clip_range(project.timeline.as_mut().unwrap(), 0, 4.5, 6.5),
            edits::RangeCut::Applied
        );
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (5., 6.));
    }

    #[test]
    fn splitting_in_silence_preserves_each_stretched_word() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
        assert_eq!((tracks[1].start, tracks[1].end), (6., 8.));
    }

    #[test]
    fn splitting_before_a_clamped_caption_preserves_the_saved_end() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.remove(0);
        source.start = 3.;
        source.text = "world".into();
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (7., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[0].end = 7.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().segments[1].end = 10.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (7., 8.));
    }

    #[test]
    fn merging_a_single_moved_piece_keeps_the_untouched_outer_edge() {
        for (index, delta, expected) in [(1, 1., (1., 5.)), (0, -0.5, (0.5, 4.))] {
            let mut project = project_with_spoken_caption();
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                2.5,
                Some(0)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[index];
            track.start += delta;
            track.end += delta;
            assert!(project.save_caption_display_timing(index, &[10.]));
            assert_eq!(
                edits::merge_clip_segments(
                    project.timeline.as_mut().unwrap(),
                    0,
                    edits::ClipMergeDirection::Next
                ),
                Some(0)
            );
            cap_project::synchronize_captions(&mut project, &[10.]);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
        }
    }

    #[test]
    fn merging_a_split_stretched_caption_keeps_both_outer_edges() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (3., 9.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            2.5,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert_eq!(
            edits::merge_clip_segments(
                project.timeline.as_mut().unwrap(),
                0,
                edits::ClipMergeDirection::Next
            ),
            Some(0)
        );
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (3., 9.));
    }

    #[test]
    fn caption_timing_follows_the_right_fragment_through_clip_edits() {
        for middle_cut in [false, true] {
            let mut project = project_with_spoken_caption();
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (2., 5.);
            assert!(project.save_caption_display_timing(0, &[10.]));
            let timeline = project.timeline.as_mut().unwrap();
            if middle_cut {
                assert_eq!(
                    edits::cut_clip_range(timeline, 0, 0.25, 0.75),
                    edits::RangeCut::Applied
                );
            } else {
                assert!(edits::split_clip_segment(timeline, 0.75, Some(0)));
            }
            cap_project::synchronize_captions(&mut project, &[10.]);
            let timeline = project.timeline.as_mut().unwrap();
            let track = &timeline.caption_segments[0];
            assert_eq!(track.display_offsets.unwrap().clip_index, 1);
            assert_eq!(track.start, if middle_cut { 1.5 } else { 2. });
            if !middle_cut {
                assert_eq!(
                    edits::merge_clip_segments(timeline, 0, edits::ClipMergeDirection::Next),
                    Some(0)
                );
                cap_project::synchronize_captions(&mut project, &[10.]);
                let track = &project.timeline.as_ref().unwrap().caption_segments[0];
                assert_eq!((track.start, track.end), (2., 5.));
            }
        }
    }

    #[test]
    fn clearing_a_sped_up_caption_keeps_half_second_splits_and_trims() {
        for (source_start, frame) in [(1., 35.), (1.25, 40.)] {
            let mut project = project_with_spoken_caption();
            project.timeline.as_mut().unwrap().segments[0].timescale = 1.5;
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.words.truncate(1);
            source.text = "hello".into();
            source.start = source_start;
            source.end = 3.;
            source.words[0].start = source.start;
            source.words[0].end = source.end;
            cap_project::synchronize_captions(&mut project, &[10.]);
            replace_caption_text(&mut project, "");
            let mut project = reload_caption_project(&project);
            let start = project.timeline.as_ref().unwrap().caption_segments[0].start;
            for (at, accepted) in [((frame - 1.) / 30., false), (frame / 30., true)] {
                let trim = prepare_caption_trim(&project, 0, at, &[10.], edits::TrimSide::End);
                assert_eq!(trim.is_some(), accepted);
                if let Some(trim) = trim {
                    let mut trimmed = project.clone();
                    trim.apply(&mut trimmed).unwrap();
                    let loaded = reload_caption_project(&trimmed);
                    let piece = &loaded.timeline.as_ref().unwrap().caption_segments[0];
                    assert_eq!(piece.start, start);
                    assert_eq!(piece.end as f32, at as f32);
                }
                assert_eq!(
                    split_caption_segment(&mut project, 0, at - start, &[10.]),
                    accepted
                );
            }
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 2);
            assert_eq!(tracks[0].end as f32, (frame / 30.) as f32);
            assert_eq!(tracks[1].start as f32, (frame / 30.) as f32);
        }
    }

    #[test]
    fn caption_split_and_trim_accept_the_minimum_at_word_precision() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.start = 1.6;
        source.words[0].start = source.start;
        source.words[0].end = 2.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        let start = f64::from(1.6_f32);
        for (duration, accepted) in [(0.499, false), (0.5, true), (0.501, true)] {
            let trim =
                prepare_caption_trim(&project, 0, start + duration, &[10.], edits::TrimSide::End);
            assert_eq!(trim.is_some(), accepted);
        }
        assert!(!split_caption_segment(&mut project, 0, 0.499, &[10.]));
        assert!(split_caption_segment(&mut project, 0, 0.5, &[10.]));
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].words[0].end, 2.1);
        assert_eq!(tracks[1].words[0].start, 2.1);
    }

    fn compressed_caption_with_one_replacement_word() -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (5., 7.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        replace_caption_text(&mut project, "");
        replace_caption_text(&mut project, "hi");
        reload_caption_project(&project)
    }

    #[test]
    fn a_one_word_caption_replacement_preserves_the_compressed_span() {
        let mut project = compressed_caption_with_one_replacement_word();
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (5., 7.));
        assert_eq!((track.words[0].start, track.words[0].end), (5., 7.));
        replace_caption_text(&mut project, "hi there");
        let loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (5., 7.));
        assert!(track.words[0].end < track.words[1].start);
    }

    #[test]
    fn clearing_a_retimed_replacement_caption_keeps_the_new_end() {
        let mut project = compressed_caption_with_one_replacement_word();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (6., 7.5);
        assert!(project.save_caption_display_timing(0, &[10.]));
        for text in ["", "hi"] {
            replace_caption_text(&mut project, text);
            project = reload_caption_project(&project);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (6., 7.5));
        }
    }

    #[test]
    fn resizing_a_blank_caption_to_the_clip_edge_survives_reload() {
        let mut project = project_with_spoken_caption();
        project.timeline.as_mut().unwrap().segments[0].end = 2.5;
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (1., 2.));
        track.end = 2.5;
        assert!(project.save_caption_display_timing(0, &[10.]));
        let loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (1., 2.5));
    }

    #[test]
    fn caption_split_checks_both_projected_word_spans_before_editing() {
        for (first_end, last_start) in [(1.125, 3.), (2., 3.875)] {
            let mut project = project_with_spoken_caption();
            let words = &mut project.captions.as_mut().unwrap().segments[0].words;
            words[0].end = first_end;
            words[1].start = last_start;
            cap_project::synchronize_captions(&mut project, &[10.]);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (2., 8.);
            assert!(project.save_caption_display_timing(0, &[10.]));
            let before = serde_json::to_vec(&project).unwrap();
            assert!(!split_caption_segment(&mut project, 0, 3., &[10.]));
            assert_eq!(serde_json::to_vec(&project).unwrap(), before);
        }
    }

    #[test]
    fn retyping_a_caption_across_clips_restores_the_pause() {
        for (split, end) in [(2.25, 3.), (3.5, 4.)] {
            let mut project = project_with_spoken_caption();
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.words[1].start = end - 0.5;
            source.words[1].end = end;
            source.end = end;
            cap_project::synchronize_captions(&mut project, &[10.]);
            assert!(edits::split_clip_segment(
                project.timeline.as_mut().unwrap(),
                split,
                Some(0)
            ));
            cap_project::synchronize_captions(&mut project, &[10.]);
            for text in ["", "hello", "hello world"] {
                replace_caption_text(&mut project, text);
                project = reload_caption_project(&project);
            }
            let tracks = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 2);
            assert_eq!((tracks[0].end, tracks[1].start), (2., f64::from(end) - 0.5));
            assert_eq!(tracks[1].text, "world");
        }
    }

    #[test]
    fn moving_a_caption_mid_replacement_preserves_source_word_times() {
        let mut project = project_with_spoken_caption();
        replace_caption_text(&mut project, "");
        replace_caption_text(&mut project, "hello");
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        track.start += 1.;
        track.end += 1.;
        let moved = (track.start, track.end);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project = reload_caption_project(&project);
        replace_caption_text(&mut project, "hello world");
        let loaded = reload_caption_project(&project);
        let words = &loaded.captions.as_ref().unwrap().segments[0].words;
        assert_eq!((words[0].start, words[0].end), (1., 2.));
        assert_eq!((words[1].start, words[1].end), (3., 4.));
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), moved);
    }

    #[test]
    fn an_empty_caption_draft_does_not_hide_a_later_caption() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words[1].start = 4.5;
        source.words[1].end = 5.;
        source.end = 5.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert!(edits::split_clip_segment(
            project.timeline.as_mut().unwrap(),
            4.,
            Some(0)
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        replace_caption_text(&mut project, "hello");
        for start in [4.25, 4.75] {
            let mut overlapping = project.clone();
            overlapping
                .captions
                .as_mut()
                .unwrap()
                .segments
                .push(cap_project::CaptionSegment {
                    id: "other".into(),
                    start,
                    end: 5.,
                    text: "other".into(),
                    words: Vec::new(),
                    recording_clip: None,
                });
            let loaded = reload_caption_project(&overlapping);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert!(
                tracks
                    .iter()
                    .any(|t| t.text.is_empty() && t.start <= 4.75 && t.end > 4.75)
            );
            assert_eq!(
                cap_rendering::drawn_caption_id(loaded.captions.as_ref().unwrap(), tracks, 4.75)
                    .as_deref(),
                Some("other")
            );
        }
    }

    fn cleared_caption_with_a_trailing_clip(
        span: (f64, f64),
        trailing_end: f64,
    ) -> ProjectConfiguration {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        let mut later = timeline.segments[0].clone();
        later.start = 5.;
        timeline.segments[0].end = 2.5;
        timeline.segments.push(later);
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = span;
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.timeline.as_mut().unwrap().segments[1].end = trailing_end;
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        reload_caption_project(&project)
    }

    #[test]
    fn clearing_a_trimmed_caption_keeps_its_end_beyond_the_project() {
        let mut project = cleared_caption_with_a_trailing_clip((6., 7.), 9.);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (6., 6.5));
        project.timeline.as_mut().unwrap().segments[1].end = 10.;
        let loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (6., 7.));
    }

    #[test]
    fn slowing_a_trimmed_blank_caption_respects_the_word_limit() {
        let mut project = cleared_caption_with_a_trailing_clip((3., 5.5), 10.);
        project.timeline.as_mut().unwrap().segments[0].timescale = 0.25;
        let loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (6., 12.));
    }

    #[test]
    fn a_single_replacement_word_fills_a_sped_up_caption() {
        let mut project = project_with_spoken_caption();
        project.timeline.as_mut().unwrap().segments[0].timescale = 2.;
        cap_project::synchronize_captions(&mut project, &[10.]);
        replace_caption_text(&mut project, "");
        replace_caption_text(&mut project, "hi");
        let loaded = reload_caption_project(&project);
        let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (0.5, 2.));
        assert_eq!((track.words[0].start, track.words[0].end), (0.5, 2.));
    }

    #[test]
    fn retyping_a_trimmed_caption_recovers_the_full_stretch() {
        for (second_end, display_start, display_end) in
            [(4.5, 2., 12.), (4., 2., 12.), (4., 2., 7.), (4., 5., 7.)]
        {
            let mut project = project_with_spoken_caption();
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.words[1].start = second_end - 1.;
            source.words[1].end = second_end;
            source.words.push(cap_project::CaptionWord {
                text: "again".into(),
                start: 5.,
                end: 6.,
            });
            source.text = "hello world again".into();
            source.end = 6.;
            let timeline = project.timeline.as_mut().unwrap();
            let mut later = timeline.segments[0].clone();
            later.start = 6.;
            timeline.segments.push(later);
            cap_project::synchronize_captions(&mut project, &[10.]);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (display_start, display_end);
            assert!(project.save_caption_display_timing(0, &[10.]));
            assert_eq!(
                edits::cut_clip_range(project.timeline.as_mut().unwrap(), 0, 4.5, 10.),
                edits::RangeCut::Applied
            );
            cap_project::synchronize_captions(&mut project, &[10.]);
            replace_caption_text(&mut project, "");
            project.timeline.as_mut().unwrap().segments[0].end = 10.;
            project = reload_caption_project(&project);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (display_start, display_end));
            for text in ["hello", "hello world", "hello world again"] {
                replace_caption_text(&mut project, text);
                project = reload_caption_project(&project);
                if display_end - display_start <= 2.5 {
                    let track = &project.timeline.as_ref().unwrap().caption_segments[0];
                    assert_eq!((track.start, track.end), (display_start, display_end));
                }
            }
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (display_start, display_end));
        }
    }

    #[test]
    fn retyping_a_cleared_caption_one_character_at_a_time_restores_the_pause() {
        for (start, end, left, right) in [(2., 8., 4., 6.), (1., 4., 2., 3.)] {
            let mut project = project_with_spoken_caption();
            if start != 1. {
                let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
                (track.start, track.end) = (start, end);
                assert!(project.save_caption_display_timing(0, &[10.]));
            }
            replace_caption_text(&mut project, "");
            replace_caption_text(&mut project, "h");
            let text = "hello world";
            for len in 0..=text.len() {
                replace_caption_text(&mut project, &text[..len]);
            }
            let loaded = reload_caption_project(&project);
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (start, end));
            assert_eq!((track.words[0].end, track.words[1].start), (left, right));
            assert!(track.cleared_word_times.is_empty());
        }
    }

    #[test]
    fn clearing_a_trimmed_caption_does_not_save_the_gap_as_an_edit() {
        let mut project = project_with_spoken_caption();
        for (start, end, visible) in [(0., 2.5, (1., 2.)), (2.5, 10., (0.5, 1.5))] {
            let clip = &mut project.timeline.as_mut().unwrap().segments[0];
            (clip.start, clip.end) = (start, end);
            cap_project::synchronize_captions(&mut project, &[10.]);
            replace_caption_text(&mut project, "");
            project = reload_caption_project(&project);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), visible);
            let clip = &mut project.timeline.as_mut().unwrap().segments[0];
            (clip.start, clip.end) = (0., 10.);
            cap_project::synchronize_captions(&mut project, &[10.]);
            replace_caption_text(&mut project, "hello world");
            project = reload_caption_project(&project);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (1., 4.));
            assert_eq!((track.words[0].end, track.words[1].start), (2., 3.));
        }
    }

    #[test]
    fn deleting_the_final_caption_fragment_keeps_the_prior_silence_cut() {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments.push(cap_project::TimelineSegment {
            start: 4.75,
            ..timeline.segments[0].clone()
        });
        timeline.segments[0].end = 4.5;
        let track = &mut timeline.caption_segments[0];
        (track.start, track.end) = (2., 8.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert_eq!(
            edits::cut_clip_range(project.timeline.as_mut().unwrap(), 0, 2.25, 2.75),
            edits::RangeCut::Applied
        );
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert!(edits::delete_clip_segments(
            project.timeline.as_mut().unwrap(),
            &[1]
        ));
        let loaded = reload_caption_project(&project);
        let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
    }

    #[test]
    fn splitting_a_stretched_caption_in_silence_preserves_both_word_edges() {
        for playhead in [5., 4., 4.25, 5.75, 6., 3.99999999, 6.00000001] {
            let mut project = project_with_spoken_caption();
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (2., 8.);
            assert!(project.save_caption_display_timing(0, &[10.]));
            assert!(split_caption_segment(
                &mut project,
                0,
                playhead - 2.,
                &[10.]
            ));
            let loaded = reload_caption_project(&project);
            let tracks = &loaded.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 2);
            assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
            assert_eq!((tracks[1].start, tracks[1].end), (6., 8.));
            assert_eq!((tracks[0].words[0].end, tracks[1].words[0].start), (4., 6.));
        }
    }

    #[test]
    fn trimming_a_stretched_caption_in_silence_keeps_the_retained_word() {
        for (side, expected) in [
            (edits::TrimSide::End, (2., 4.)),
            (edits::TrimSide::Start, (6., 8.)),
        ] {
            let mut project = project_with_spoken_caption();
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (2., 8.);
            assert!(project.save_caption_display_timing(0, &[10.]));
            let trim = prepare_caption_trim(&project, 0, 5., &[10.], side).unwrap();
            trim.apply(&mut project).unwrap();
            let loaded = reload_caption_project(&project);
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
            assert_eq!(track.words.len(), 1);
            assert_eq!(
                (track.words[0].start, track.words[0].end),
                (expected.0 as f32, expected.1 as f32)
            );
        }
    }

    #[test]
    fn pasting_back_a_cleared_caption_restores_the_original_pause() {
        for (start, end, left, right) in [(2., 8., 4., 6.), (1., 4., 2., 3.)] {
            let mut project = project_with_spoken_caption();
            if start != 1. {
                let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
                (track.start, track.end) = (start, end);
                assert!(project.save_caption_display_timing(0, &[10.]));
            }
            replace_caption_text(&mut project, "");
            let mut cleared = reload_caption_project(&project);
            replace_caption_text(&mut cleared, "hello world");
            let loaded = reload_caption_project(&cleared);
            let track = &loaded.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (start, end));
            assert_eq!((track.words[0].end, track.words[1].start), (left, right));
            let words = &loaded.captions.as_ref().unwrap().segments[0].words;
            assert_eq!((words[0].start, words[0].end), (1., 2.));
            assert_eq!((words[1].start, words[1].end), (3., 4.));
        }
    }

    #[test]
    fn moved_and_stretched_caption_cuts_use_the_original_word_clock() {
        let mut project = project_with_spoken_caption();
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (3., 9.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let trim = prepare_caption_trim(&project, 0, 4., &[10.], edits::TrimSide::Start).unwrap();
        let mut trimmed = project.clone();
        trim.apply(&mut trimmed).unwrap();
        cap_project::synchronize_captions(&mut trimmed, &[10.]);
        let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (4., 9.));
        assert!(split_caption_segment(&mut project, 0, 1., &[10.]));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (3., 4.));
        assert_eq!((tracks[1].start, tracks[1].end), (4., 9.));
        assert_eq!(project.captions.unwrap().segments[0].end, 1.5);
    }

    #[test]
    fn display_timing_moves_with_a_repeated_clip_and_survives_deleting_the_other() {
        let mut project = project_with_spoken_caption();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments.push(timeline.segments[0].clone());
        cap_project::synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 5.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        assert!(crate::editor_clips::move_clip(
            project.timeline.as_mut().unwrap(),
            0,
            2
        ));
        cap_project::synchronize_captions(&mut project, &[10.]);
        let timeline = project.timeline.as_mut().unwrap();
        assert_eq!(timeline.caption_segments[0].start, 1.);
        assert_eq!(timeline.caption_segments[1].start, 12.);
        assert!(edits::delete_clip_segments(timeline, &[0]));
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert_eq!(project.timeline.unwrap().caption_segments[0].start, 2.);
    }

    #[test]
    fn a_caption_trim_can_discard_less_than_the_split_minimum() {
        use edits::TrimSide::{End, Start};
        for (side, other, at, start, end) in
            [(Start, End, 0.25, 1.25, 4.), (End, Start, 2.75, 1., 3.75)]
        {
            let mut project = project_with_spoken_caption();
            assert!(!split_caption_segment(&mut project, 0, at, &[10.]));
            assert!(prepare_caption_trim(&project, 0, 1. + at, &[10.], other).is_none());
            let trim = prepare_caption_trim(&project, 0, 1. + at, &[10.], side).unwrap();
            assert_eq!(trim.apply(&mut project).as_deref(), Some("spoken"));
            cap_project::synchronize_captions(&mut project, &[10.]);
            let captions = &project.captions.as_ref().unwrap().segments;
            assert_eq!(captions.len(), 1);
            let caption = &captions[0];
            assert_eq!(caption.id, "spoken");
            assert_eq!((caption.start, caption.end), (start, end));
            assert_eq!((caption.words[0].start, caption.words[0].end), (start, 2.));
            assert_eq!((caption.words[1].start, caption.words[1].end), (3., end));
            let tracks = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.len(), 1);
            assert_eq!(
                (tracks[0].start, tracks[0].end),
                (f64::from(start), f64::from(end))
            );
        }
    }

    #[test]
    fn trimming_between_words_checks_the_remaining_visible_duration() {
        let mut project = project_with_spoken_caption();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words[0].end = 1.25;
        source.words[1].start = 3.75;
        cap_project::synchronize_captions(&mut project, &[10.]);
        for (side, playhead) in [
            (edits::TrimSide::Start, 1.375),
            (edits::TrimSide::End, 3.625),
        ] {
            assert!(prepare_caption_trim(&project, 0, playhead, &[10.], side).is_none());
        }
    }

    #[test]
    fn a_caption_trim_follows_the_kept_piece_after_projection() {
        use edits::TrimSide::{End, Start};
        let mut original = project_with_spoken_caption();
        let timeline = original.timeline.as_mut().unwrap();
        timeline.caption_segments[0].font_size_override = Some(37);
        let clips = &mut timeline.segments;
        let mut second = clips[0].clone();
        clips[0].end = 2.5;
        second.start = 2.5;
        clips.push(second);
        let captions = &mut original.captions.as_mut().unwrap().segments;
        let spoken = &mut captions[0];
        spoken.words = [
            ("hello", 1., 1.5),
            ("there", 1.875, 2.),
            ("world", 3., 3.125),
            ("again", 3.5, 4.),
        ]
        .map(|(text, start, end)| cap_project::CaptionWord {
            text: text.into(),
            start,
            end,
        })
        .into();
        spoken.text = caption_text_from_words(&spoken.words);
        captions.push(cap_project::CaptionSegment {
            id: "next".into(),
            start: 7.,
            end: 8.,
            text: "next".into(),
            ..Default::default()
        });
        cap_project::synchronize_captions(&mut original, &[10.]);
        let before = &original.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(before.len(), 3);
        for (side, index, at, kept, bounds, text) in [
            (Start, 1, 3.25, "again", (3.5, 4.), "hello there again"),
            (End, 0, 1.75, "hello", (1., 1.5), "hello world again"),
        ] {
            let mut project = original.clone();
            let mut history = ProjectHistory::new(project.clone());
            let trim = prepare_caption_trim(&project, index, at, &[10.], side).unwrap();
            let track_id = trim.apply(&mut project).unwrap();
            cap_project::synchronize_captions(&mut project, &[10.]);
            history.record(&project);
            let verify = |project: &ProjectConfiguration| {
                let tracks = &project.timeline.as_ref().unwrap().caption_segments;
                assert_eq!(tracks.len(), before.len());
                for (i, track) in tracks.iter().enumerate() {
                    if i != index {
                        assert_eq!(
                            serde_json::to_vec(track).unwrap(),
                            serde_json::to_vec(&before[i]).unwrap()
                        );
                    }
                }
                let selected = &tracks[index];
                assert_eq!(selected.text, kept);
                assert_eq!((selected.start, selected.end), bounds);
                assert_eq!(selected.font_size_override, Some(37));
                assert_eq!(CaptionTrim::selected_index(project, &track_id), Some(index));
                let source = &project.captions.as_ref().unwrap().segments[0];
                assert_eq!(source.text, text);
                assert_eq!(caption_text_from_words(&source.words), text);
            };
            verify(&project);
            let restored = history.undo().unwrap();
            assert_eq!(
                serde_json::to_vec(restored).unwrap(),
                serde_json::to_vec(&original).unwrap()
            );
            let redone = history.redo().unwrap();
            verify(redone);
            let mut reopened: ProjectConfiguration =
                serde_json::from_slice(&serde_json::to_vec(redone).unwrap()).unwrap();
            cap_project::synchronize_captions(&mut reopened, &[10.]);
            verify(&reopened);
        }
    }

    #[test]
    fn trimming_across_a_clip_boundary_cannot_duplicate_a_spoken_word() {
        let mut project = project_with_spoken_caption();
        let clips = &mut project.timeline.as_mut().unwrap().segments;
        let mut second = clips[0].clone();
        clips[0].end = 2.;
        second.start = 2.;
        clips.push(second);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words.truncate(1);
        source.words[0].end = 3.;
        source.end = 3.;
        source.text = caption_text_from_words(&source.words);
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert_eq!(project.timeline.as_ref().unwrap().caption_segments.len(), 2);
        for (side, index, at) in [
            (edits::TrimSide::Start, 1, 2.25),
            (edits::TrimSide::End, 0, 1.75),
        ] {
            assert!(prepare_caption_trim(&project, index, at, &[10.], side).is_none());
        }
    }

    #[test]
    fn a_caption_trim_refuses_to_change_a_repeated_source_span() {
        let mut project = project_with_spoken_caption();
        let clips = &mut project.timeline.as_mut().unwrap().segments;
        clips.push(clips[0].clone());
        cap_project::synchronize_captions(&mut project, &[10.]);
        assert_eq!(project.timeline.as_ref().unwrap().caption_segments.len(), 2);
        for (side, index, at) in [
            (edits::TrimSide::Start, 1, 11.25),
            (edits::TrimSide::End, 0, 3.75),
        ] {
            assert!(prepare_caption_trim(&project, index, at, &[10.], side).is_none());
        }
    }

    #[test]
    fn a_3d_trim_samples_the_cut_and_keeps_the_remaining_keyframes() {
        use edits::TrimSide::{End, Start};
        for (side, other, time, expected) in [
            (Start, End, 1.25, [(0., 0.25), (0.75, 1.), (2.75, 3.)]),
            (End, Start, 3.75, [(0., 0.), (1., 1.), (2.75, 2.75)]),
        ] {
            let mut timeline = project_with_spoken_caption().timeline.unwrap();
            let mut shot = edits::default_camera3d_segment(1., 4.);
            shot.tracks.pan_x = [0., 1., 3.]
                .map(|t| cap_project::Camera3DKeyframe {
                    time: t,
                    value: t,
                    in_easing: Some([1., 1.]),
                    out_easing: Some([0., 0.]),
                })
                .into();
            timeline.camera3d_segments.push(shot);
            assert!(!split_camera3d_segment(&mut timeline, 0, time - 1.));
            assert!(!edits::trim_camera3d_to_playhead(
                &mut timeline,
                0,
                time,
                other
            ));
            assert!(edits::trim_camera3d_to_playhead(
                &mut timeline,
                0,
                time,
                side
            ));
            assert_eq!(timeline.camera3d_segments.len(), 1);
            let shot = &timeline.camera3d_segments[0];
            assert_eq!(shot.end - shot.start, 2.75);
            let keys = &shot.tracks.pan_x;
            assert_eq!(keys.len(), expected.len());
            for (key, pair) in keys.iter().zip(expected) {
                assert_eq!((key.time, key.value), pair);
            }
        }
    }

    #[test]
    fn caption_split_and_delete_update_the_source_master() {
        let mut project = project_with_spoken_caption();
        assert!(split_caption_segment(&mut project, 0, 1.5, &[10.0]));
        cap_project::synchronize_captions(&mut project, &[10.0]);
        let captions = project.captions.as_ref().unwrap();
        assert_eq!(captions.segments.len(), 2);
        assert_eq!(captions.segments[0].text, "hello");
        assert_eq!(captions.segments[1].text, "world");
        assert_eq!(project.timeline.as_ref().unwrap().caption_segments.len(), 2);

        assert!(delete_caption_segments(&mut project, &[1]));
        cap_project::synchronize_captions(&mut project, &[10.0]);
        assert_eq!(project.captions.as_ref().unwrap().segments.len(), 1);
        assert_eq!(project.timeline.as_ref().unwrap().caption_segments.len(), 1);
    }

    // A migrated 10 s recording cut into 4..12 and 12..14 (a held tail from
    // 10 s) with a 1 s crossfade, so both pieces of the same recording
    // overlap at 7..8. A caption tied to it at 12.2..13.8 shows at 7.2..8.8
    // through the second piece, and splitting it at 7.9, inside the overlap,
    // cuts it at 12.9 rather than at the first piece's 11.9.
    #[test]
    fn a_tied_caption_inside_a_crossfade_of_its_own_clip_splits() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "start": 4.0, "end": 12.0, "timescale": 1.0 },
                    { "recordingSegment": 0, "start": 12.0, "end": 14.0, "timescale": 1.0 }
                ],
                "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 1.0 }],
                "zoomSegments": []
            },
            "captions": {
                "segments": [{
                    "id": "caption-tail", "start": 12.2, "end": 13.8,
                    "text": "Held tail", "recordingSegment": 0
                }],
                "settings": { "enabled": true },
                "sourceTimed": true
            }
        }))
        .unwrap();
        cap_project::synchronize_captions(&mut project, &[10.0]);
        let track = project.timeline.as_ref().unwrap().caption_segments[0].clone();
        assert!((track.start - 7.2).abs() < 1e-4 && (track.end - 8.8).abs() < 1e-4);

        assert!(split_caption_segment(
            &mut project,
            0,
            7.9 - track.start,
            &[10.0]
        ));
        let halves: Vec<_> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| {
                let near = |time: f32| (f64::from(time) * 1000.0).round() / 1000.0;
                (
                    near(segment.start),
                    near(segment.end),
                    segment.recording_clip,
                )
            })
            .collect();
        assert_eq!(halves, [(12.2, 12.9, Some(0)), (12.9, 13.8, Some(0))]);
    }

    #[test]
    fn both_halves_of_a_split_hand_added_caption_survive_a_new_transcript() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0 }],
                "zoomSegments": []
            },
            "captions": {
                "segments": [{ "id": "caption-1-a", "start": 4.0, "end": 6.0, "text": "Chapter two" }],
                "settings": { "enabled": true },
                "sourceTimed": true
            }
        }))
        .unwrap();
        cap_project::synchronize_captions(&mut project, &[10.0]);

        assert!(split_caption_segment(&mut project, 0, 1.0, &[10.0]));
        let ids: Vec<String> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| segment.id.clone())
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.iter().all(|id| id.starts_with("caption-")), "{ids:?}");

        crate::transcription::apply_caption_result(&mut project, Vec::new(), "en", &[10.0], 10.0);
        assert_eq!(project.captions.as_ref().unwrap().segments.len(), 2);
    }

    #[test]
    fn caption_split_delete_survives_a_repeated_trimmed_edl() {
        let mut project = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![
                    cap_project::TimelineSegment {
                        recording_clip: 0,
                        start: 0.5,
                        end: 4.5,
                        timescale: 1.0,
                        name: None,
                        speed_audio_mode: None,
                        hide_cursor: None,
                        voice_eq: None,
                        volume: None,
                    },
                    cap_project::TimelineSegment {
                        recording_clip: 0,
                        start: 0.5,
                        end: 4.5,
                        timescale: 1.0,
                        name: None,
                        speed_audio_mode: None,
                        hide_cursor: None,
                        voice_eq: None,
                        volume: None,
                    },
                ],
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                camera3d_segments: Vec::new(),
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
            }),
            captions: Some(cap_project::CaptionsData {
                segments: vec![cap_project::CaptionSegment {
                    id: "spoken".into(),
                    start: 1.0,
                    end: 4.0,
                    text: "hello world".into(),
                    words: vec![
                        cap_project::CaptionWord {
                            text: "hello".into(),
                            start: 1.0,
                            end: 2.0,
                        },
                        cap_project::CaptionWord {
                            text: "world".into(),
                            start: 3.0,
                            end: 4.0,
                        },
                    ],
                    recording_clip: None,
                }],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        cap_project::synchronize_captions(&mut project, &[10.0]);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0].id,
            "spoken::edl0"
        );

        assert!(split_caption_segment(&mut project, 0, 1.5, &[10.0]));
        let tail_source_id = project.captions.as_ref().unwrap().segments[1].id.clone();
        assert_ne!(tail_source_id, "spoken");
        assert_eq!(
            cap_project::source_caption_id(&tail_source_id),
            tail_source_id
        );
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[1].id,
            tail_source_id
        );

        cap_project::synchronize_captions(&mut project, &[10.0]);
        assert_eq!(project.timeline.as_ref().unwrap().caption_segments.len(), 4);
        let tail_index = project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .position(|segment| cap_project::source_caption_id(&segment.id) == tail_source_id)
            .unwrap();
        assert!(delete_caption_segments(&mut project, &[tail_index]));
        cap_project::synchronize_captions(&mut project, &[10.0]);

        assert_eq!(project.captions.as_ref().unwrap().segments.len(), 1);
        assert_eq!(project.captions.as_ref().unwrap().segments[0].id, "spoken");
        let remaining = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(remaining.len(), 2);
        assert!(
            remaining
                .iter()
                .all(|segment| cap_project::source_caption_id(&segment.id) == "spoken")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_maximizes_only_below_the_full_editor_layout() {
        assert!(prefer_maximized(768., 343.));
        assert!(prefer_maximized(1275., 627.));
        assert!(prefer_maximized(975., 800.));
        assert!(!prefer_maximized(976., 628.));
        assert!(!prefer_maximized(1275., 788.));
    }

    #[test]
    fn responsive_editor_fits_the_intel_visible_workarea() {
        let layout = EditorVerticalLayout::new(652., DEFAULT_TIMELINE_HEIGHT);
        assert_eq!(layout.player_min_height, MIN_PLAYER_HEIGHT);
        assert_eq!(layout.timeline_height, DEFAULT_TIMELINE_HEIGHT);
        assert_eq!(editor_player_width(992., SIDEBAR_WIDTH), 550.);
    }

    #[test]
    fn responsive_editor_hugs_its_rows_and_still_fits_a_short_viewport() {
        // The four-row scratch project: chrome plus four rows and their gaps.
        assert_eq!(timeline::hug_height(4), 268.);
        assert_eq!(timeline::hug_height(0), timeline::MIN_HUG_HEIGHT);
        for rows in 1..12usize {
            let hug = timeline::hug_height(rows);
            assert_eq!(
                EditorVerticalLayout::new(1200., hug).timeline_height,
                hug,
                "{rows} rows should hug exactly on a tall window"
            );
            let layout = EditorVerticalLayout::new(652., hug);
            assert!(
                layout.player_min_height + layout.timeline_height + HEADER_HEIGHT + 8. <= 652.001
            );
        }
    }

    #[test]
    fn responsive_editor_restores_the_preferred_split_after_resize() {
        let preferred = 500.;
        let sizes = [1200., 652., 600., 480., 1200.];
        let layouts = sizes.map(|height| EditorVerticalLayout::new(height, preferred));
        assert_eq!(layouts[0].timeline_height, preferred);
        assert_eq!(layouts[1].timeline_height, 264.);
        assert_eq!(layouts[4].timeline_height, preferred);
        for (height, layout) in sizes.into_iter().zip(layouts) {
            assert!(layout.player_min_height > 156.);
            assert!(layout.timeline_height > 160.);
            assert!(
                layout.player_min_height + layout.timeline_height + HEADER_HEIGHT + 8.
                    <= height + 0.001
            );
        }
    }

    #[test]
    fn responsive_editor_clamps_both_ends_of_the_resize_gesture() {
        for height in [480., 600., 652., 800., 1200.] {
            let low = EditorVerticalLayout::new(height, -1000.);
            let high = EditorVerticalLayout::new(height, 10000.);
            assert!(low.timeline_height <= high.timeline_height);
            assert!(low.timeline_height > 0.);
            assert!(
                high.player_min_height + high.timeline_height + HEADER_HEIGHT + 8.
                    <= height + 0.001
            );
        }
        // The floor is one visible row, which is what lets a two-track project
        // hug instead of padding the card out to the reference split.
        assert_eq!(
            EditorVerticalLayout::new(800., -1000.).timeline_height,
            timeline::MIN_HUG_HEIGHT
        );
        assert_eq!(
            EditorVerticalLayout::new(800., 10000.).timeline_height,
            412.
        );
    }

    #[test]
    fn responsive_editor_preserves_the_spacious_layout() {
        let layout = EditorVerticalLayout::new(800., DEFAULT_TIMELINE_HEIGHT);
        assert_eq!(layout.player_min_height, MIN_PLAYER_HEIGHT);
        assert_eq!(layout.timeline_height, DEFAULT_TIMELINE_HEIGHT);
        for windows in [false, true] {
            for captions in [false, true] {
                assert!(!compact_header_controls(1275., windows, captions));
            }
        }
    }

    #[test]
    fn responsive_editor_reserves_space_for_windows_controls_and_captions() {
        assert!(compact_header_controls(992., true, true));
        assert!(!compact_header_controls(992., true, false));
        assert!(!compact_header_controls(992., false, true));
        assert!(compact_header_controls(800., true, false));
        assert!(compact_header_controls(800., false, true));
        assert_eq!(editor_player_width(800., SIDEBAR_WIDTH), 782.);
    }

    #[test]
    fn responsive_editor_keeps_the_preview_at_tiled_window_widths() {
        assert!(overlay_side_panel(512.));
        assert_eq!(editor_player_width(512., SIDEBAR_WIDTH), 494.);
        assert!(overlay_side_panel(919.));
        assert!(!overlay_side_panel(920.));
        assert_eq!(editor_player_width(1024., SIDEBAR_WIDTH), 582.);
    }

    fn open_sidebar_menu_for_test(
        kind: crate::editor_tabs::SidebarMenu,
    ) -> Option<crate::editor_tabs::OpenMenu> {
        Some(crate::editor_tabs::OpenMenu {
            kind,
            state: ui::MenuState::new(
                point(px(12.), px(24.)),
                &[
                    ui::MenuItem::new("First", true),
                    ui::MenuItem::new("Second", false),
                ],
            ),
        })
    }

    #[test]
    fn indexed_sidebar_menus_are_dismissed_when_their_target_can_change() {
        use crate::editor_tabs::SidebarMenu;

        for kind in [
            SidebarMenu::TextFontFamily(0),
            SidebarMenu::TextWeight(1),
            SidebarMenu::Camera3DEasing(5),
        ] {
            let mut menu = open_sidebar_menu_for_test(kind);
            dismiss_indexed_sidebar_menu(&mut menu);
            assert!(menu.is_none(), "{kind:?}");
        }
    }

    #[test]
    fn indexed_sidebar_menu_invalidation_preserves_global_menu_navigation() {
        use crate::editor_tabs::SidebarMenu;

        for kind in [
            SidebarMenu::BackgroundCornerStyle,
            SidebarMenu::BackgroundPaddingMode,
            SidebarMenu::CameraBlur,
            SidebarMenu::CameraShape,
            SidebarMenu::CameraCornerStyle,
            SidebarMenu::AudioStereo,
            SidebarMenu::CaptionModel,
            SidebarMenu::CaptionLanguage,
            SidebarMenu::CaptionFont,
            SidebarMenu::CaptionHighlightStyle,
            SidebarMenu::CaptionPosition,
            SidebarMenu::CaptionAnimation,
            SidebarMenu::CaptionWeight,
            SidebarMenu::KeyboardFont,
            SidebarMenu::KeyboardWeight,
        ] {
            let mut menu = open_sidebar_menu_for_test(kind);
            let state = &mut menu.as_mut().unwrap().state;
            assert_eq!(state.on_key("down"), ui::MenuKey::Moved);
            let expected = state.clone();
            dismiss_indexed_sidebar_menu(&mut menu);
            let remaining = menu.as_mut().unwrap();
            assert_eq!(remaining.kind, kind);
            assert_eq!(remaining.state, expected);
            assert_eq!(remaining.state.on_key("enter"), ui::MenuKey::Commit(1));
        }
    }

    #[test]
    fn indexed_sidebar_menu_cannot_retarget_after_delete_or_history_change() {
        use crate::editor_tabs::SidebarMenu;

        let mut project = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                camera3d_segments: vec![
                    edits::default_camera3d_segment(0.0, 2.0),
                    edits::default_camera3d_segment(2.0, 4.0),
                ],
            }),
            ..Default::default()
        };
        let mut history = ProjectHistory::new(project.clone());
        let mut menu = open_sidebar_menu_for_test(SidebarMenu::Camera3DEasing(0));
        assert_eq!(
            menu.as_mut().unwrap().state.on_key("backspace"),
            ui::MenuKey::Ignored
        );
        assert!(edits::delete_segments(
            project.timeline.as_mut().unwrap(),
            TrackKind::ThreeD,
            &[0],
        ));
        assert_eq!(
            project.timeline.as_ref().unwrap().camera3d_segments[0].start,
            2.0
        );
        dismiss_indexed_sidebar_menu(&mut menu);
        assert!(menu.is_none());
        history.record(&project);

        menu = open_sidebar_menu_for_test(SidebarMenu::Camera3DEasing(0));
        project = history.undo().unwrap().clone();
        assert_eq!(
            project.timeline.as_ref().unwrap().camera3d_segments[0].start,
            0.0
        );
        dismiss_indexed_sidebar_menu(&mut menu);
        assert!(menu.is_none());

        menu = open_sidebar_menu_for_test(SidebarMenu::Camera3DEasing(1));
        project = history.redo().unwrap().clone();
        assert_eq!(
            project.timeline.as_ref().unwrap().camera3d_segments.len(),
            1
        );
        dismiss_indexed_sidebar_menu(&mut menu);
        assert!(menu.is_none());
    }

    #[test]
    fn playback_shortcut_is_reserved_for_bare_space_outside_text_fields_and_menus() {
        let space = gpui::Keystroke::parse("space").unwrap();
        assert!(is_playback_shortcut(&space, false, false));
        assert!(!is_playback_shortcut(&space, true, false));
        assert!(!is_playback_shortcut(&space, false, true));
        for key in [
            "enter",
            "s",
            "shift-space",
            "cmd-space",
            "ctrl-space",
            "alt-space",
        ] {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            assert!(!is_playback_shortcut(&keystroke, false, false), "{key}");
        }
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    mod empty_zoom_lane {
        use super::*;

        struct LaneView {
            editor: Entity<EditorWindow>,
            _driver: TransportDriver,
            _project: tempfile::TempDir,
        }

        impl Render for LaneView {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let viewport_width = f32::from(window.viewport_size().width);
                self.editor.update(cx, |editor, cx| {
                    // A column, as in the editor: the body is `flex_1` over an
                    // absolute scroller, so anything else lays it out zero tall.
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(editor.render_timeline_body(viewport_width, cx))
                })
            }
        }

        // A loaded studio project with recorded cursor data and no zooms yet,
        // which is when the lane shows its Generate prompt.
        fn fixture(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
            let project = tempfile::tempdir().unwrap();
            let (handle, driver, _) = transport();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| {
                    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
                        "timeline": {
                            "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }],
                            "zoomSegments": []
                        }
                    }))
                    .unwrap();
                    editor.set_summary(
                        ProjectSummary {
                            platform: None,
                            blank: false,
                            has_keyboard_capture: false,
                            recordings: Arc::new(ProjectRecordingsMeta {
                                segments: Vec::new(),
                            }),
                            pretty_name: "Recording".into(),
                            timeline: TimelineModel::build(&config, false, false),
                            duration: 30.,
                            has_camera: false,
                            has_cursor_data: true,
                            recorded_cursor_family: None,
                            clip_display_durations: vec![30.],
                            recording_duration: 30.,
                            multiple_clips: false,
                            has_microphone: false,
                            has_system_audio: false,
                            has_stereo_mic: false,
                            recording_clips: 1,
                            recorded_fps: Vec::new(),
                        },
                        window,
                        cx,
                    );
                    editor.set_project(config, window, cx);
                    editor.transport = Some(handle);
                });
                LaneView {
                    editor,
                    _driver: driver,
                    _project: project,
                }
            });
            (view.read_with(cx, |view, _| view.editor.clone()), cx)
        }

        fn press(cx: &mut gpui::VisualTestContext, position: Point<Pixels>) {
            cx.simulate_mouse_move(position, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(position, MouseButton::Left, gpui::Modifiers::default());
        }

        #[gpui::test]
        fn a_press_beside_the_generate_prompt_starts_a_new_zoom(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = fixture(cx);
            let lane = cx.debug_bounds("zoom-generate-prompt").unwrap();
            let prompt = cx.debug_bounds("zoom-generate-hit").unwrap();
            let beside = point(lane.left() + px(24.), lane.center().y);
            assert!(!prompt.contains(&beside));
            press(cx, beside);
            editor.read_with(cx, |editor, _| {
                assert!(matches!(
                    editor.drag.as_ref().map(|drag| &drag.kind),
                    Some(DragKind::CreateZoom { .. })
                ));
            });
        }

        #[gpui::test]
        fn a_new_zoom_starts_at_the_default_zoom_amount_setting(cx: &mut gpui::TestAppContext) {
            let settings = tempfile::tempdir().unwrap();
            let store = settings.path().join("store");
            std::fs::write(
                &store,
                r#"{ "general_settings": { "defaultZoomAmount": 2.5 } }"#,
            )
            .unwrap();
            crate::store::set_test_tauri_store_path(Some(store));
            let (editor, cx) = fixture(cx);
            let index = editor.update_in(cx, |editor, window, cx| {
                editor.create_gap_segment(TrackKind::Zoom, 4., 6., window, cx)
            });
            let amount = editor.read_with(cx, |editor, _| {
                editor.project.timeline.as_ref().unwrap().zoom_segments[index].amount
            });
            crate::store::set_test_tauri_store_path(None);
            assert_eq!(amount, 2.5);
        }

        #[gpui::test]
        fn a_press_on_the_generate_prompt_copy_does_not_start_a_zoom(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = fixture(cx);
            let prompt = cx.debug_bounds("zoom-generate-hit").unwrap();
            press(cx, point(prompt.left() + px(4.), prompt.center().y));
            editor.read_with(cx, |editor, _| assert!(editor.drag.is_none()));
        }

        #[gpui::test]
        fn a_press_beside_the_prompt_while_generating_does_not_start_a_zoom(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = fixture(cx);
            editor.update(cx, |editor, cx| {
                editor.generating_auto_zoom = true;
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let lane = cx.debug_bounds("zoom-generate-prompt").unwrap();
            press(cx, point(lane.left() + px(24.), lane.center().y));
            editor.read_with(cx, |editor, _| assert!(editor.drag.is_none()));
        }
    }

    pub(in crate::editor_window) mod clip_transitions {
        use super::*;

        struct ClipRowView {
            editor: Entity<EditorWindow>,
            _driver: TransportDriver,
            _project: tempfile::TempDir,
        }

        impl Render for ClipRowView {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let viewport_width = f32::from(window.viewport_size().width);
                self.editor.update(cx, |editor, cx| {
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .px(px(timeline::content_left() - timeline::TRACK_GUTTER))
                        .track_focus(&editor.focus)
                        .on_key_down(cx.listener(EditorWindow::on_ready_key))
                        .on_mouse_move(cx.listener(|editor, event: &MouseMoveEvent, window, cx| {
                            if event.dragging() {
                                editor.move_timeline_pointer(event, window, cx);
                            }
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(EditorWindow::release_timeline_pointer),
                        )
                        .child(editor.render_timeline_body(viewport_width, cx))
                })
            }
        }

        /// One 10s recording split at 4s: the two halves the bug report was
        /// about.
        pub(in crate::editor_window) fn split_clip(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
            let project = tempfile::tempdir().unwrap();
            let (handle, driver, _) = transport();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| {
                    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
                        "timeline": {
                            "segments": [
                                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 4.0 },
                                { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 10.0 }
                            ],
                            "zoomSegments": []
                        }
                    }))
                    .unwrap();
                    editor.set_summary(
                        ProjectSummary {
                            platform: None,
                            blank: false,
                            has_keyboard_capture: false,
                            recordings: Arc::new(ProjectRecordingsMeta {
                                segments: Vec::new(),
                            }),
                            pretty_name: "Recording".into(),
                            timeline: TimelineModel::build(&config, false, false),
                            duration: 10.,
                            has_camera: false,
                            has_cursor_data: false,
                            recorded_cursor_family: None,
                            clip_display_durations: vec![10.],
                            recording_duration: 10.,
                            multiple_clips: false,
                            has_microphone: false,
                            has_system_audio: false,
                            has_stereo_mic: false,
                            recording_clips: 1,
                            recorded_fps: Vec::new(),
                        },
                        window,
                        cx,
                    );
                    editor.set_project(config, window, cx);
                    editor.transport = Some(handle);
                    editor.headless_editor = true;
                    assert!(editor.project_ready());
                });
                // Hover and edits redraw the editor's timeline section, not
                // the editor itself; this view draws the rows in its place.
                let rows = editor.read(cx).timeline_view.clone();
                cx.observe(&rows, |_, _, cx| cx.notify()).detach();
                ClipRowView {
                    editor,
                    _driver: driver,
                    _project: project,
                }
            });
            (view.read_with(cx, |view, _| view.editor.clone()), cx)
        }

        /// Where output time `time` sits on screen, and the seconds one pixel
        /// covers.
        fn x_of(
            editor: &Entity<EditorWindow>,
            cx: &mut gpui::VisualTestContext,
            time: f64,
        ) -> (f32, f64) {
            let viewport_width = cx.update(|window, _| f32::from(window.viewport_size().width));
            editor.read_with(cx, |editor, _| {
                let secs_per_pixel = editor.secs_per_pixel(viewport_width);
                (
                    timeline::content_left()
                        + ((time - editor.view.transform.position) / secs_per_pixel) as f32,
                    secs_per_pixel,
                )
            })
        }

        fn clip_row_y(cx: &mut gpui::VisualTestContext) -> Pixels {
            cx.debug_bounds("timeline-row-Clip-0").unwrap().center().y
        }

        fn drag_to(editor: &Entity<EditorWindow>, cx: &mut gpui::VisualTestContext, x: f32) {
            editor.update_in(cx, |editor, window, cx| {
                editor.drag_mouse_move(x - 1., false, window, cx);
                editor.drag_mouse_move(x, false, window, cx);
                editor.drag_mouse_up(window, cx);
            });
            cx.run_until_parked();
        }

        fn transition(
            editor: &Entity<EditorWindow>,
            cx: &mut gpui::VisualTestContext,
        ) -> Option<cap_project::ClipTransition> {
            editor.read_with(cx, |editor, _| {
                editor
                    .project
                    .timeline
                    .as_ref()
                    .and_then(|timeline| timeline.effective_transition(1))
            })
        }

        #[gpui::test]
        fn timeline_tail_imports_keep_their_start_and_survive_undo_and_reopen(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            editor.update_in(cx, |editor, window, cx| {
                let initial_entries = editor.history.entry_count();
                editor.commit_audio_import(
                    0,
                    8.,
                    ImportedAudio {
                        path: "assets/audio/voice.wav".into(),
                        name: "Voice".into(),
                        duration: 6.,
                    },
                    window,
                    cx,
                );
                assert_eq!(editor.total_duration(), 14.);
                assert_eq!(
                    (editor.timeline.audio[0].start, editor.timeline.audio[0].end),
                    (8., 14.)
                );
                editor.add_style_at(0, 15., window, cx);
                assert_eq!(
                    (editor.timeline.style[0].start, editor.timeline.style[0].end),
                    (15., 18.)
                );
                editor.commit_image_import(
                    0,
                    18.,
                    crate::import::ImportedEditorImage {
                        path: "assets/end.png".into(),
                        name: "End".into(),
                        width: 160,
                        height: 90,
                    },
                    window,
                    cx,
                );
                assert_eq!(editor.total_duration(), 21.);
                editor.add_segment_at_click(TrackKind::Text, 0, 22., window, cx);
                assert_eq!(editor.history.entry_count(), initial_entries + 4);
                let end = editor.total_duration();
                assert!(end > 22.);
                editor.undo(window, cx);
                assert_eq!(editor.total_duration(), 21.);
                assert!(editor.timeline.text.is_empty());
                assert!(editor.history.can_redo());
                editor.redo(window, cx);
                assert_eq!(editor.total_duration(), end);
                assert!(!editor.history.can_redo());
                let saved = tempfile::tempdir().unwrap();
                editor.project.write(saved.path()).unwrap();
                let reopened = ProjectConfiguration::load(saved.path()).unwrap();
                let timeline = reopened.timeline.as_ref().unwrap();
                assert_eq!(timeline.video_duration(), 10.);
                assert_eq!(timeline.duration(), end);
                assert_eq!(timeline.image_segments[0].start, 18.);
                assert_eq!(timeline.text_segments[0].start, 22.);
                assert!(timeline.get_segment_time(12.).is_none());
            });
        }

        #[gpui::test]
        fn clip_reorder_crossing_a_cut_discards_the_dissolve_preview_and_undoes_once(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (x, scale) = x_of(&editor, cx, 7.);
            let (left, _) = x_of(&editor, cx, 1.);
            let y = clip_row_y(cx);
            cx.simulate_mouse_down(
                point(px(x), y),
                MouseButton::Left,
                gpui::Modifiers::default(),
            );
            editor.update_in(cx, |editor, window, cx| {
                editor.drag_mouse_move(x - (0.6 / scale) as f32, false, window, cx);
                assert!(
                    editor
                        .project
                        .timeline
                        .as_ref()
                        .unwrap()
                        .transitions
                        .is_empty()
                );
                let mut preview = editor.project.clone();
                editor.preview_clip_transition(&mut preview);
                assert!(
                    preview
                        .timeline
                        .as_ref()
                        .unwrap()
                        .effective_transition(1)
                        .is_some()
                );
                editor.drag_mouse_move(left, false, window, cx);
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 0.);
                assert!(editor.view.preview_time.is_none());
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("clip-insertion").is_some());
            editor.update_in(cx, |editor, window, cx| {
                editor.drag_mouse_up(window, cx);
                assert_eq!(
                    editor.selection,
                    Some(Selection::single(TrackKind::Clip, 0))
                );
                assert_eq!(editor.playhead, 0.);
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 4.);
                assert!(
                    editor
                        .project
                        .timeline
                        .as_ref()
                        .unwrap()
                        .transitions
                        .is_empty()
                );
                editor.undo(window, cx);
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 0.);
                assert!(!editor.history.can_undo());
                editor.redo(window, cx);
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 4.);
            });
        }

        #[gpui::test]
        fn clip_reorder_cancels_on_escape_or_return_to_source_without_a_history_entry(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (x, _) = x_of(&editor, cx, 2.);
            let (right, _) = x_of(&editor, cx, 7.);
            let y = clip_row_y(cx);
            let down = point(px(x), y);
            let target = point(px(right), y);
            let modifiers = gpui::Modifiers::default();
            for cancel in [true, false] {
                cx.simulate_mouse_down(down, MouseButton::Left, modifiers);
                cx.simulate_mouse_move(target, Some(MouseButton::Left), modifiers);
                cx.run_until_parked();
                assert!(cx.debug_bounds("clip-insertion").is_some());
                if cancel {
                    cx.simulate_keystrokes("escape");
                    editor.read_with(cx, |editor, _| assert!(editor.drag.is_none()));
                } else {
                    cx.simulate_mouse_move(down, Some(MouseButton::Left), modifiers);
                }
                cx.simulate_mouse_up(
                    if cancel { target } else { down },
                    MouseButton::Left,
                    modifiers,
                );
                editor.read_with(cx, |editor, _| {
                    assert!(editor.drag.is_none());
                    assert!(!editor.history.can_undo());
                    assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 0.);
                });
            }
            cx.simulate_mouse_down(down, MouseButton::Left, modifiers);
            cx.simulate_mouse_up(target, MouseButton::Left, modifiers);
            editor.read_with(cx, |editor, _| {
                assert_eq!(
                    editor.selection,
                    Some(Selection::single(TrackKind::Clip, 1))
                );
                assert_eq!(editor.playhead, 6.);
                assert_eq!(editor.project.get_segment_time(6.).unwrap().0, 0.);
            });
        }

        #[gpui::test]
        fn clip_reorder_with_cmd_or_ctrl_crosses_a_cut_without_creating_a_transition(
            cx: &mut gpui::TestAppContext,
        ) {
            for platform in [true, false] {
                let (editor, cx) = split_clip(cx);
                let modifiers = gpui::Modifiers {
                    platform,
                    control: !platform,
                    ..Default::default()
                };
                let (x, _) = x_of(&editor, cx, 7.);
                let (left, _) = x_of(&editor, cx, 2.);
                let y = clip_row_y(cx);
                let down = point(px(x), y);
                let target = point(px(left), y);
                cx.simulate_mouse_down(down, MouseButton::Left, modifiers);
                cx.simulate_mouse_move(point(px(x - 20.), y), Some(MouseButton::Left), modifiers);
                editor.read_with(cx, |editor, _| assert!(!editor.drag.unwrap().moved));
                cx.simulate_mouse_move(target, Some(MouseButton::Left), modifiers);
                cx.run_until_parked();
                assert!(cx.debug_bounds("clip-insertion").is_some());
                cx.simulate_mouse_up(target, MouseButton::Left, modifiers);
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 4.);
                    assert_eq!(
                        editor.selection,
                        Some(Selection::single(TrackKind::Clip, 0))
                    );
                    assert!(editor.history.can_undo());
                });
                assert!(transition(&editor, cx).is_none());
            }
        }

        #[gpui::test]
        fn clip_reorder_preserves_modified_clicks_and_shift_range_selection(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (left, _) = x_of(&editor, cx, 2.);
            let (right, _) = x_of(&editor, cx, 7.);
            let y = clip_row_y(cx);
            let first = point(px(left), y);
            let second = point(px(right), y);
            let plain = gpui::Modifiers::default();
            cx.simulate_mouse_down(first, MouseButton::Left, plain);
            cx.simulate_mouse_up(first, MouseButton::Left, plain);
            let cmd = gpui::Modifiers {
                platform: true,
                ..plain
            };
            for (offset, expected) in [(3., vec![0, 1]), (0., vec![0])] {
                cx.simulate_mouse_down(second, MouseButton::Left, cmd);
                cx.simulate_mouse_up(point(px(right - offset), y), MouseButton::Left, cmd);
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.selection.as_ref().unwrap().indices, expected);
                    assert!(!editor.history.can_undo());
                });
            }
            let shift = gpui::Modifiers {
                shift: true,
                ..plain
            };
            cx.simulate_mouse_down(second, MouseButton::Left, shift);
            cx.simulate_mouse_move(first, Some(MouseButton::Left), shift);
            cx.simulate_mouse_up(first, MouseButton::Left, shift);
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.selection.as_ref().unwrap().indices, [0, 1]);
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 0.);
                assert!(!editor.history.can_undo());
            });
        }

        #[gpui::test]
        fn clip_reorder_with_cmd_or_ctrl_scrolls_to_an_offscreen_cut(
            cx: &mut gpui::TestAppContext,
        ) {
            for platform in [true, false] {
                let (editor, cx) = split_clip(cx);
                editor.update(cx, |editor, cx| {
                    let timeline = editor.project.timeline.as_mut().unwrap();
                    timeline.segments[1].end = 28.;
                    assert!(edits::split_clip_segment(timeline, 24., Some(1)));
                    editor.clip_display_durations = vec![28.];
                    editor.history = ProjectHistory::new(editor.project.clone());
                    editor.rebuild_timeline();
                    editor.view.transform = timeline::Transform {
                        position: 20.8,
                        zoom: 3.,
                    };
                    cx.notify();
                });
                cx.run_until_parked();
                let (x, _) = x_of(&editor, cx, 22.);
                let (right, _) = x_of(&editor, cx, 23.8);
                let y = cx.debug_bounds("timeline-row-Clip-0").unwrap().top() + px(8.);
                let edge = point(px(right - 6.), y);
                let modifiers = gpui::Modifiers {
                    platform,
                    control: !platform,
                    ..Default::default()
                };
                cx.simulate_click(edge, modifiers);
                cx.update(|window, cx| window.simulate_next_frame(cx));
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.view.transform.position, 20.8);
                    assert_eq!(
                        editor.selection,
                        Some(Selection::single(TrackKind::Clip, 1))
                    );
                });
                cx.simulate_mouse_down(point(px(x), y), MouseButton::Left, modifiers);
                cx.simulate_mouse_move(edge, Some(MouseButton::Left), modifiers);
                for _ in 0..64 {
                    assert!(cx.update(|window, cx| window.simulate_next_frame(cx)) > 0);
                    if editor.read_with(cx, |editor, _| editor.view.transform.position > 21.1) {
                        break;
                    }
                }
                cx.run_until_parked();
                assert!(cx.debug_bounds("clip-insertion").is_some());
                cx.simulate_mouse_up(edge, MouseButton::Left, modifiers);
                editor.read_with(cx, |editor, _| {
                    let clips = &editor.project.timeline.as_ref().unwrap().segments;
                    assert_eq!(
                        [clips[0].start, clips[1].start, clips[2].start],
                        [0., 24., 4.]
                    );
                });
            }
        }

        #[gpui::test]
        fn lane_reorder_scrolls_on_the_next_frame_and_stops_on_cancel(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| {
                editor.tracks.text = 40;
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            editor.update_in(cx, |editor, window, cx| {
                let bounds = editor.timeline_scroll.bounds();
                let source = editor
                    .timeline
                    .rows
                    .iter()
                    .find(|row| row.kind == TrackKind::Text)
                    .copied()
                    .unwrap();
                editor.begin_lane_reorder(source, bounds.center(), window, cx);
                editor.update_lane_reorder(
                    point(bounds.center().x, bounds.bottom() - px(8.)),
                    window,
                    cx,
                );
                assert!(editor.lane_reorder.unwrap().autoscroll_pending);
            });
            assert!(cx.update(|window, cx| window.simulate_next_frame(cx)) > 0);
            let offset = editor.update(cx, |editor, cx| {
                editor.cancel_lane_reorder(cx);
                editor.timeline_scroll.offset().y
            });
            assert!(offset < px(0.));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.timeline_scroll.offset().y, offset)
            });
        }

        #[gpui::test]
        fn clip_reorder_can_grab_a_clip_fully_covered_by_two_transitions(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| {
                let timeline = editor.project.timeline.as_mut().unwrap();
                assert!(edits::split_clip_segment(timeline, 6., Some(1)));
                for index in [1, 2] {
                    assert!(crate::editor_clips::set_clip_transition(
                        timeline,
                        index,
                        cap_project::ClipTransitionType::CrossFade,
                        1.,
                    ));
                }
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            let row = cx.debug_bounds("timeline-row-Clip-0").unwrap();
            let band = cx.debug_bounds("clip-transition-1").unwrap();
            let (x, _) = x_of(&editor, cx, 3.75);
            let (left, _) = x_of(&editor, cx, 1.);
            let press = point(px(x), row.top() + px(8.));
            let drop = point(px(left), press.y);
            let plain = gpui::Modifiers::default();
            assert!(!band.contains(&press));
            assert!(band.contains(&point(press.x, row.center().y)));
            cx.simulate_mouse_move(press, None, plain);
            cx.run_until_parked();
            cx.simulate_mouse_down(press, MouseButton::Left, plain);
            editor.read_with(cx, |editor, _| {
                let drag = editor.drag.unwrap();
                assert!(matches!(drag.kind, DragKind::ClipBody(_)));
                assert_eq!(drag.index, 1);
            });
            cx.simulate_mouse_move(drop, Some(MouseButton::Left), plain);
            cx.simulate_mouse_up(drop, MouseButton::Left, plain);
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 4.);
            });
        }

        #[gpui::test]
        fn undo_during_a_clip_transition_preview_preserves_the_previous_split(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.edit(
                    |timeline| edits::split_clip_segment(timeline, 7., Some(1)),
                    window,
                    cx,
                ));
            });
            cx.run_until_parked();
            let (x, _) = x_of(&editor, cx, 5.5);
            let (to, scale) = x_of(&editor, cx, 5.);
            let y = clip_row_y(cx);
            let plain = gpui::Modifiers::default();
            cx.simulate_mouse_down(point(px(x), y), MouseButton::Left, plain);
            cx.simulate_mouse_move(point(px(to), y), Some(MouseButton::Left), plain);
            editor.read_with(cx, |editor, _| {
                let mut preview = editor.project.clone();
                editor.preview_clip_transition(&mut preview);
                assert!(preview.timeline.unwrap().effective_transition(1).is_some());
            });
            cx.simulate_keystrokes("cmd-z");
            cx.simulate_mouse_up(point(px(to), y), MouseButton::Left, plain);
            editor.read_with(cx, |editor, _| {
                assert!(editor.drag.is_none());
                assert_eq!(editor.timeline.clips.len(), 3);
                assert!(editor.history.can_redo());
            });
            assert!(transition(&editor, cx).is_none());
            cx.simulate_keystrokes("cmd-shift-z");
            let saved = transition(&editor, cx).unwrap();
            assert!((saved.duration - 0.5).abs() < scale);
            cx.simulate_keystrokes("cmd-z cmd-z");
            editor.read_with(cx, |editor, _| assert_eq!(editor.timeline.clips.len(), 2));
        }

        #[gpui::test]
        fn clip_reorder_can_grab_a_hovered_short_clip_between_its_trim_handles(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (_, scale) = x_of(&editor, cx, 0.);
            let y = clip_row_y(cx);
            for width in [12., 32., 48., 90.] {
                let cut = width * scale;
                editor.update(cx, |editor, cx| {
                    let clips = &mut editor.project.timeline.as_mut().unwrap().segments;
                    clips[0].end = cut;
                    clips[1].start = cut;
                    editor.rebuild_timeline();
                    cx.notify();
                });
                cx.run_until_parked();
                let (center, _) = x_of(&editor, cx, cut / 2.);
                let at = point(px(center), y);
                cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
                cx.run_until_parked();
                cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
                editor.update(cx, |editor, cx| {
                    assert!(editor.clip_speed.is_none());
                    assert!(editor.cancel_clip_body(cx), "clip width {width}");
                });
                cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::default());
            }
        }

        #[gpui::test]
        fn clip_reorder_crosses_by_one_pixel_and_rejects_an_outside_drop(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (x, _) = x_of(&editor, cx, 2.);
            let (cut, _) = x_of(&editor, cx, 4.);
            let y = clip_row_y(cx);
            let press = point(px(x), y);
            let left = point(px(cut - 1.), y);
            let right = point(px(cut + 1.), y);
            let modifiers = gpui::Modifiers::default();
            cx.simulate_mouse_down(press, MouseButton::Left, modifiers);
            cx.simulate_mouse_move(left, Some(MouseButton::Left), modifiers);
            cx.run_until_parked();
            assert!(cx.debug_bounds("clip-insertion").is_none());
            cx.simulate_mouse_move(right, Some(MouseButton::Left), modifiers);
            cx.run_until_parked();
            assert!(cx.debug_bounds("clip-insertion").is_some());
            editor.update_in(cx, |editor, window, cx| {
                let invalid = point(right.x, editor.timeline_scroll.bounds().top() - px(20.));
                assert!(editor.clip_drag_outside(invalid, window, cx));
                let DragKind::ClipBody(body) = editor.drag.unwrap().kind else {
                    panic!("expected clip body");
                };
                assert_eq!(body.cursor(), gpui::CursorStyle::OperationNotAllowed);
                editor.drag_mouse_up(window, cx);
                assert!(!editor.history.can_undo());
                assert_eq!(editor.project.get_segment_time(0.).unwrap().0, 0.);
            });
        }

        #[gpui::test]
        fn dragging_one_half_of_a_split_clip_onto_the_other_makes_a_transition(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (x, secs_per_pixel) = x_of(&editor, cx, 7.0);
            let y = clip_row_y(cx);
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.simulate_mouse_down(
                point(px(x), y),
                MouseButton::Left,
                gpui::Modifiers::default(),
            );
            let pull = (0.6 / secs_per_pixel) as f32;
            drag_to(&editor, cx, x - pull);

            let made = transition(&editor, cx).expect("the drag made a transition");
            assert_eq!(made.kind, cap_project::ClipTransitionType::CrossFade);
            assert!(
                (made.duration - 0.6).abs() < secs_per_pixel * 2.,
                "{made:?}"
            );
            editor.read_with(cx, |editor, _| {
                assert!((editor.timeline.total_duration - (10. - made.duration)).abs() < 1e-9);
                assert!(editor.transition_drag_base.is_none());
            });

            editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            assert!(
                transition(&editor, cx).is_none(),
                "one undo takes the whole drag back"
            );
            editor.update_in(cx, |editor, window, cx| editor.redo(window, cx));
            assert_eq!(
                transition(&editor, cx).map(|t| t.duration),
                Some(made.duration)
            );
        }

        /// A caption is stored in recording time and projected onto the
        /// timeline; a transition drag moves its clip, so the words have to
        /// be projected again with the box, not only the box rippled.
        #[gpui::test]
        fn a_transition_drag_moves_caption_words_with_their_clip(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| {
                editor.project.captions = Some(cap_project::CaptionsData {
                    segments: vec![cap_project::CaptionSegment {
                        id: "said".into(),
                        start: 6.0,
                        end: 7.0,
                        text: "hello there".into(),
                        words: vec![
                            cap_project::CaptionWord {
                                text: "hello".into(),
                                start: 6.0,
                                end: 6.5,
                            },
                            cap_project::CaptionWord {
                                text: "there".into(),
                                start: 6.5,
                                end: 7.0,
                            },
                        ],
                        recording_clip: None,
                    }],
                    settings: Default::default(),
                    source_timed: true,
                });
                editor.synchronize_caption_track(true);
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            let caption = |editor: &Entity<EditorWindow>, cx: &mut gpui::VisualTestContext| {
                editor.read_with(cx, |editor, _| {
                    let segment =
                        editor.project.timeline.as_ref().unwrap().caption_segments[0].clone();
                    (segment.start, segment.words[0].start)
                })
            };
            let (start, word) = caption(&editor, cx);
            assert!((start - 6.0).abs() < 1e-6 && (f64::from(word) - 6.0).abs() < 1e-4);

            let (x, secs_per_pixel) = x_of(&editor, cx, 7.0);
            let y = clip_row_y(cx);
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.simulate_mouse_down(
                point(px(x), y),
                MouseButton::Left,
                gpui::Modifiers::default(),
            );
            drag_to(&editor, cx, x - (0.6 / secs_per_pixel) as f32);
            let made = transition(&editor, cx).expect("the drag made a transition");

            let (start, word) = caption(&editor, cx);
            let expected = 6.0 - made.duration;
            assert!(
                (start - expected).abs() < 1e-3,
                "box at {start}, expected {expected}"
            );
            assert!(
                (f64::from(word) - expected).abs() < 1e-3,
                "first word at {word}, box at {start}"
            );
        }

        #[gpui::test]
        fn a_transition_drag_moves_transcript_words_with_their_clip(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            let word_output = |editor: &Entity<EditorWindow>, cx: &mut gpui::VisualTestContext| {
                editor.update(cx, |editor, _| {
                    editor.transcript_refresh();
                    editor
                        .transcript
                        .edl
                        .as_ref()
                        .unwrap()
                        .source_to_output(6.0)
                })
            };
            editor.update(cx, |editor, _| {
                editor.project.captions = Some(cap_project::CaptionsData {
                    segments: vec![cap_project::CaptionSegment {
                        id: "said".into(),
                        start: 6.0,
                        end: 7.0,
                        text: "hello".into(),
                        words: vec![cap_project::CaptionWord {
                            text: "hello".into(),
                            start: 6.0,
                            end: 7.0,
                        }],
                        recording_clip: None,
                    }],
                    settings: Default::default(),
                    source_timed: true,
                });
                editor.transcript.open = true;
                editor.transcript.dirty = true;
            });
            assert_eq!(word_output(&editor, cx), Some(6.0));

            let (x, secs_per_pixel) = x_of(&editor, cx, 7.0);
            let y = clip_row_y(cx);
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.simulate_mouse_down(
                point(px(x), y),
                MouseButton::Left,
                gpui::Modifiers::default(),
            );
            drag_to(&editor, cx, x - (0.6 / secs_per_pixel) as f32);
            let made = transition(&editor, cx).expect("the drag made a transition");

            let output = word_output(&editor, cx).unwrap();
            let expected = 6.0 - made.duration;
            assert!(
                (output - expected).abs() < 1e-9,
                "the word plays at {expected}, the transcript seeks to {output}"
            );
        }

        #[gpui::test]
        fn renumbering_the_clips_closes_the_transition_popover(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| {
                let timeline = editor.project.timeline.as_mut().unwrap();
                assert!(edits::split_clip_segment(timeline, 7.0, None));
                for index in [1, 2] {
                    assert!(crate::editor_clips::set_clip_transition(
                        timeline,
                        index,
                        cap_project::ClipTransitionType::CrossFade,
                        0.5,
                    ));
                }
                editor.rebuild_timeline();
                cx.notify();
            });
            editor.update_in(cx, |editor, window, cx| {
                editor.open_transition_popover(2, point(px(400.), px(500.)), window, cx);
            });
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.transition_popover_index(), Some(2));
            });

            // Splitting the first clip moves the cut the popover was on to
            // index 3, and puts a different transition at index 2.
            editor.update(cx, |editor, cx| {
                let timeline = editor.project.timeline.as_mut().unwrap();
                assert!(edits::split_clip_segment(timeline, 1.0, Some(0)));
                assert!(timeline.effective_transition(2).is_some());
                editor.rebuild_timeline();
                cx.notify();
            });
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.transition_popover_index(), None);
            });
        }

        #[gpui::test]
        fn a_press_that_moves_right_first_only_selects_the_clip(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            let (x, _) = x_of(&editor, cx, 7.0);
            let y = clip_row_y(cx);
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.simulate_mouse_down(
                point(px(x), y),
                MouseButton::Left,
                gpui::Modifiers::default(),
            );
            drag_to(&editor, cx, x + 40.);
            assert!(transition(&editor, cx).is_none());
            editor.read_with(cx, |editor, _| {
                assert_eq!(
                    editor.selection,
                    Some(Selection::single(TrackKind::Clip, 1))
                );
            });
        }

        #[gpui::test]
        fn the_plus_at_a_cut_adds_a_transition_and_opens_its_popover(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (x, _) = x_of(&editor, cx, 6.0);
            let y = clip_row_y(cx);
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.run_until_parked();
            let chip = cx
                .debug_bounds("clip-transition-add-1")
                .expect("hovering the clip shows the + at its cut");
            cx.simulate_mouse_move(chip.center(), None, gpui::Modifiers::default());
            cx.simulate_click(chip.center(), gpui::Modifiers::default());
            cx.run_until_parked();

            let made = transition(&editor, cx).expect("the + made a transition");
            assert_eq!(made.kind, cap_project::ClipTransitionType::CrossFade);
            assert_eq!(made.duration, DEFAULT_CLIP_TRANSITION_DURATION);
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.transition_popover_index(), Some(1));
            });

            editor.update_in(cx, |editor, window, cx| {
                editor.set_clip_transition(
                    1,
                    Some((cap_project::ClipTransitionType::PushUp, made.duration)),
                    window,
                    cx,
                );
            });
            assert_eq!(
                transition(&editor, cx).map(|t| t.kind),
                Some(cap_project::ClipTransitionType::PushUp)
            );
            editor.update_in(cx, |editor, window, cx| editor.delete_selection(window, cx));
            assert!(transition(&editor, cx).is_none());
            editor.read_with(cx, |editor, _| {
                assert!(editor.transition_popover.is_none());
                assert_eq!(editor.project.timeline.as_ref().unwrap().segments.len(), 2);
            });
        }

        /// Marker mode, the Markers button's toggle, claims a press on a clip:
        /// the press goes to placing a marker (which the test editor, with no
        /// engine behind it, cannot keep), never to selecting, moving or
        /// splitting the clip, and the mode stays on for the next one.
        #[gpui::test]
        fn marker_mode_claims_a_press_on_the_timeline(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| editor.toggle_marker_mode(cx));
            cx.run_until_parked();
            let (x, _) = x_of(&editor, cx, 2.0);
            let y = clip_row_y(cx);
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.simulate_click(point(px(x), y), gpui::Modifiers::default());
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.markers.mode);
                assert!(editor.selection.is_none());
                assert!(editor.drag.is_none());
                let timeline = editor.project.timeline.as_ref().unwrap();
                assert_eq!(timeline.segments.len(), 2, "no clip was split");
            });
        }

        /// Split and marker mode both claim a press, so turning one on turns
        /// the other off, and Esc ends marker mode.
        #[gpui::test]
        fn marker_mode_and_split_mode_take_turns(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| editor.toggle_marker_mode(cx));
            editor.update(cx, |editor, cx| editor.toggle_split_mode(cx));
            editor.read_with(cx, |editor, _| {
                assert!(editor.split_mode);
                assert!(!editor.markers.mode);
            });
            editor.update(cx, |editor, cx| editor.toggle_marker_mode(cx));
            editor.read_with(cx, |editor, _| {
                assert!(editor.markers.mode);
                assert!(!editor.split_mode);
            });
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.marker_escape(window, cx));
            });
            editor.read_with(cx, |editor, _| assert!(!editor.markers.mode));
        }

        fn empty_text_lane_point(
            editor: &Entity<EditorWindow>,
            cx: &mut gpui::VisualTestContext,
        ) -> gpui::Point<Pixels> {
            editor.update(cx, |editor, cx| {
                editor.tracks.text = 1;
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            let (x, _) = x_of(editor, cx, 5.0);
            let y = cx
                .debug_bounds("timeline-row-Text-0")
                .expect("the text lane is drawn")
                .center()
                .y;
            point(px(x), y)
        }

        fn text_count(editor: &Entity<EditorWindow>, cx: &mut gpui::VisualTestContext) -> usize {
            editor.read_with(cx, |editor, _| {
                editor
                    .project
                    .timeline
                    .as_ref()
                    .map_or(0, |timeline| timeline.text_segments.len())
            })
        }

        #[gpui::test]
        fn a_click_on_an_empty_lane_adds_on_release(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            let at = empty_text_lane_point(&editor, cx);
            cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
            cx.run_until_parked();
            assert_eq!(text_count(&editor, cx), 0, "the press alone adds nothing");
            cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::default());
            cx.run_until_parked();
            assert_eq!(text_count(&editor, cx), 1);
        }

        #[gpui::test]
        fn a_press_on_an_empty_lane_that_becomes_a_marquee_adds_nothing(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let at = empty_text_lane_point(&editor, cx);
            cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::default());
            cx.run_until_parked();
            editor.update(cx, |editor, cx| {
                editor.begin_range_drag(5.0, Some(f32::from(at.y)), cx)
            });
            cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::default());
            cx.run_until_parked();
            assert_eq!(text_count(&editor, cx), 0);
            editor.read_with(cx, |editor, _| assert!(editor.range.pending_add.is_none()));
        }

        fn press_empty_key_lane(
            editor: &Entity<EditorWindow>,
            cx: &mut gpui::VisualTestContext,
            offer: crate::editor_tabs::KeyLaneOffer,
        ) {
            editor.update(cx, |editor, cx| {
                editor.tracks.keyboard = true;
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            editor.update(cx, |editor, cx| {
                editor.key_lane_offer = offer;
                cx.notify();
            });
            cx.run_until_parked();
            let (x, _) = x_of(editor, cx, 5.0);
            let y = cx
                .debug_bounds("timeline-row-Keyboard-0")
                .expect("the keyboard lane is drawn")
                .center()
                .y;
            cx.simulate_mouse_move(point(px(x), y), None, gpui::Modifiers::default());
            cx.simulate_click(point(px(x), y), gpui::Modifiers::default());
            cx.run_until_parked();
        }

        /// The empty keyboard lane's press does what its copy says: offering
        /// the recording's keys or its hidden typing, it does not open Add
        /// Keystrokes. (Changing the setting needs an engine behind the
        /// editor, which this test editor does not have.)
        #[gpui::test]
        fn the_empty_key_lane_only_adds_keys_by_hand_when_it_says_so(
            cx: &mut gpui::TestAppContext,
        ) {
            for offer in [
                crate::editor_tabs::KeyLaneOffer::Typing,
                crate::editor_tabs::KeyLaneOffer::Recorded,
            ] {
                let (editor, cx) = split_clip(cx);
                press_empty_key_lane(&editor, cx, offer);
                editor.read_with(cx, |editor, _| {
                    assert!(editor.key_prompt.is_none(), "{offer:?}");
                });
            }
        }

        /// With nothing recorded to show, the lane's press opens Add
        /// Keystrokes at the pressed time.
        #[gpui::test]
        fn the_empty_key_lane_adds_keys_by_hand_when_none_were_recorded(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            press_empty_key_lane(&editor, cx, crate::editor_tabs::KeyLaneOffer::AddByHand);
            editor.read_with(cx, |editor, _| {
                let at = editor.key_prompt.expect("Add Keystrokes is open");
                assert!((at - 5.0).abs() < 0.1, "{at}");
                assert!(!crate::editor_tabs::keyboard_settings(&editor.project).show_typing);
            });
        }

        #[gpui::test]
        fn split_mode_presses_go_through_a_transition(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| {
                assert!(crate::editor_clips::set_clip_transition(
                    editor.project.timeline.as_mut().unwrap(),
                    1,
                    cap_project::ClipTransitionType::Zoom,
                    1.0,
                ));
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("clip-transition-1").is_some());
            editor.update(cx, |editor, cx| editor.toggle_split_mode(cx));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("clip-transition-1").is_none(),
                "the band steps aside so the press reaches the split"
            );
        }

        #[gpui::test]
        fn dragging_a_transitions_edges_changes_its_length(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, cx| {
                assert!(crate::editor_clips::set_clip_transition(
                    editor.project.timeline.as_mut().unwrap(),
                    1,
                    cap_project::ClipTransitionType::WipeLeft,
                    1.0,
                ));
                editor.rebuild_timeline();
                cx.notify();
            });
            cx.run_until_parked();
            let (_, secs_per_pixel) = x_of(&editor, cx, 0.0);
            let band = cx
                .debug_bounds("clip-transition-1")
                .expect("the transition is drawn");
            let left_edge = point(band.left() + px(2.), band.center().y);
            cx.simulate_mouse_move(left_edge, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(left_edge, MouseButton::Left, gpui::Modifiers::default());
            let grow = (0.5 / secs_per_pixel) as f32;
            drag_to(&editor, cx, f32::from(left_edge.x) - grow);
            let longer = transition(&editor, cx).unwrap();
            assert_eq!(longer.kind, cap_project::ClipTransitionType::WipeLeft);
            assert!(
                (longer.duration - 1.5).abs() < secs_per_pixel * 2.,
                "{longer:?}"
            );

            cx.run_until_parked();
            let band = cx.debug_bounds("clip-transition-1").unwrap();
            let right_edge = point(band.right() - px(2.), band.center().y);
            cx.simulate_mouse_move(right_edge, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(right_edge, MouseButton::Left, gpui::Modifiers::default());
            drag_to(
                &editor,
                cx,
                f32::from(right_edge.x) - (1.0 / secs_per_pixel) as f32,
            );
            let shorter = transition(&editor, cx).unwrap();
            assert!(
                (shorter.duration - 0.5).abs() < secs_per_pixel * 2.,
                "{shorter:?}"
            );
        }

        #[gpui::test]
        fn q_and_w_never_fall_back_to_the_clip_while_overlays_are_picked(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, _| {
                editor.playhead = 2.;
                for side in [edits::TrimSide::Start, edits::TrimSide::End] {
                    assert_eq!(editor.trim_target(side), Some(TrackKind::Clip));
                }

                editor.selection = Some(Selection {
                    track: TrackKind::Zoom,
                    indices: vec![0, 1],
                });
                for side in [edits::TrimSide::Start, edits::TrimSide::End] {
                    assert_eq!(editor.trim_target(side), None);
                }

                editor.selection = None;
                editor.range.group = vec![
                    Selection::single(TrackKind::Zoom, 0),
                    Selection::single(TrackKind::Text, 0),
                ];
                for side in [edits::TrimSide::Start, edits::TrimSide::End] {
                    assert_eq!(editor.trim_target(side), None);
                }
            });
        }

        #[gpui::test]
        fn marking_in_and_out_hands_delete_to_the_range(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.set_selection(Some(Selection::single(TrackKind::Clip, 0)), cx);
                editor.range.group = vec![Selection::single(TrackKind::Zoom, 0)];
                editor.playhead = 1.;
                editor.mark_in(window, cx);
                editor.playhead = 3.;
                editor.mark_out(window, cx);
                assert!(editor.selection.is_none());
                assert!(editor.range.group.is_empty());
                assert_eq!(editor.timeline_range(), Some((1., 3.)));
            });
        }

        #[gpui::test]
        fn split_follows_the_playhead_while_the_hover_is_hidden(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, _| {
                editor.playhead = 5.;
                editor.view.preview_time = Some(2.);
                assert_eq!(editor.split_time(), 2.);
                editor.playing = true;
                assert_eq!(editor.split_time(), 5.);
            });
        }

        #[gpui::test]
        fn right_click_keeps_a_marquee_group_only_when_it_hits_a_member(
            cx: &mut gpui::TestAppContext,
        ) {
            let (editor, cx) = split_clip(cx);
            let (x, _) = x_of(&editor, cx, 2.);
            editor.update_in(cx, |editor, window, cx| {
                editor.timeline.zoom.push(timeline::Segment {
                    start: 1.,
                    end: 3.,
                    lane: 0,
                    detail: timeline::SegmentDetail::Zoom {
                        amount: 1.5,
                        automatic: false,
                    },
                });
                let group = vec![
                    Selection::single(TrackKind::Zoom, 0),
                    Selection::single(TrackKind::Text, 0),
                ];
                editor.range.group = group.clone();
                let event = MouseDownEvent {
                    button: MouseButton::Right,
                    position: point(px(x), px(100.)),
                    ..Default::default()
                };
                editor.track_context_menu(TrackKind::Zoom, 0, &event, window, cx);
                assert_eq!(editor.range.group, group);
                assert!(editor.selection.is_none());

                editor.track_context_menu(TrackKind::Clip, 0, &event, window, cx);
                assert!(editor.range.group.is_empty());
                assert_eq!(
                    editor.selection,
                    Some(Selection::single(TrackKind::Clip, 0))
                );
            });
        }

        #[gpui::test]
        fn marking_or_dragging_a_range_releases_the_selected_marker(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update_in(cx, |editor, window, cx| {
                let marker = cap_project::TimelineMarker::new(0, 5.);
                let id = marker.id.clone();
                editor.project.markers.push(marker);

                editor.markers.selected = Some(id.clone());
                editor.playhead = 1.;
                editor.mark_in(window, cx);
                assert!(editor.markers.selected.is_none());

                editor.markers.selected = Some(id.clone());
                editor.playhead = 3.;
                editor.mark_out(window, cx);
                assert!(editor.markers.selected.is_none());
                assert_eq!(editor.timeline_range(), Some((1., 3.)));

                editor.markers.selected = Some(id);
                editor.begin_range_drag(1., None, cx);
                assert!(editor.markers.selected.is_none());
                assert_eq!(editor.project.markers.len(), 1);
            });
        }

        #[cfg(target_os = "linux")]
        #[gpui::test]
        fn a_mouse_wheel_pans_through_time_when_the_tracks_fit(cx: &mut gpui::TestAppContext) {
            let (editor, cx) = split_clip(cx);
            editor.update(cx, |editor, _| {
                editor.view.transform.zoom = 2.;
                editor.view.transform.position = 0.;
            });
            cx.run_until_parked();
            let y = clip_row_y(cx);
            let wheel = |delta| gpui::ScrollWheelEvent {
                position: point(px(200.), y),
                delta,
                modifiers: gpui::Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
            };
            let position = |cx: &mut gpui::VisualTestContext| {
                editor.read_with(cx, |editor, _| editor.view.transform.position)
            };

            let swipe = wheel(gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))));
            editor.update_in(cx, |editor, window, cx| {
                assert!(!editor.wheel_pans_time(&swipe, window));
                editor.timeline_wheel(&swipe, window, cx);
            });
            assert_eq!(position(cx), 0.);

            // X11 reports a touchpad as fractional lines.
            let touchpad = wheel(gpui::ScrollDelta::Lines(point(0., -0.4)));
            editor.update_in(cx, |editor, window, _| {
                assert!(!editor.wheel_pans_time(&touchpad, window));
            });

            let notch = wheel(gpui::ScrollDelta::Lines(point(0., -3.)));
            editor.update_in(cx, |editor, window, cx| {
                assert!(editor.wheel_pans_time(&notch, window));
                editor.timeline_wheel(&notch, window, cx);
            });
            let later = position(cx);
            assert!(later > 0., "{later}");

            let back = wheel(gpui::ScrollDelta::Lines(point(0., 3.)));
            editor.update_in(cx, |editor, window, cx| {
                editor.timeline_wheel(&back, window, cx)
            });
            assert!(position(cx) < later);
        }
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn preview_click_returns_focus_to_the_editor(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("unreadable".into(), window, cx);
        });
        let (input_focus, editor_focus) = editor.read_with(cx, |editor, cx| {
            (
                editor.name_input.read(cx).focus_handle(),
                editor.focus.clone(),
            )
        });

        cx.update(|window, cx| window.focus(&input_focus, cx));
        cx.update(|window, _| assert!(input_focus.is_focused(window)));

        let preview = cx.debug_bounds("editor-preview-canvas").unwrap();
        cx.simulate_mouse_move(preview.center(), None, gpui::Modifiers::default());
        cx.simulate_click(preview.center(), gpui::Modifiers::default());

        cx.update(|window, _| {
            assert!(!input_focus.is_focused(window));
            assert!(editor_focus.is_focused(window));
        });
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn dialog_click_over_the_preview_keeps_its_focus(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("unreadable".into(), window, cx);
            editor.open_preset_dialog(PresetDialog::Create { default: false }, window, cx);
        });
        let input_focus = editor.read_with(cx, |editor, cx| {
            editor.preset_name_input.read(cx).focus_handle()
        });
        cx.run_until_parked();
        cx.update(|window, _| assert!(input_focus.is_focused(window)));

        let preview = cx.debug_bounds("editor-preview-canvas").unwrap();
        let title = cx.debug_bounds("preset-dialog").unwrap().origin + point(px(8.), px(8.));
        assert!(preview.contains(&title));
        cx.simulate_mouse_move(title, None, gpui::Modifiers::default());
        cx.simulate_click(title, gpui::Modifiers::default());

        cx.update(|window, _| assert!(input_focus.is_focused(window)));
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn caption_download_tick_rebuilds_only_the_sidebar(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("captions".into(), window, cx);
        });
        let sidebar = editor.read_with(cx, |editor, _| editor.sidebar_view.clone());
        let editor_notifies = Rc::new(Cell::new(0));
        let sidebar_notifies = Rc::new(Cell::new(0));
        let _subscriptions = cx.update(|_, cx| {
            let editor_count = editor_notifies.clone();
            let sidebar_count = sidebar_notifies.clone();
            [
                cx.observe(&editor, move |_, _| {
                    editor_count.set(editor_count.get() + 1)
                }),
                cx.observe(&sidebar, move |_, _| {
                    sidebar_count.set(sidebar_count.get() + 1)
                }),
            ]
        });
        cx.run_until_parked();
        editor_notifies.set(0);
        sidebar_notifies.set(0);

        editor.update(cx, |editor, cx| editor.repaint_caption_download(cx));

        assert_eq!(editor_notifies.get(), 0);
        assert_eq!(sidebar_notifies.get(), 1);
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn field_sync_rewrites_only_unfocused_fields_whose_value_moved(cx: &mut gpui::TestAppContext) {
        use crate::{editor_panels::FieldKey, editor_tabs::OffsetKind};

        fn text(
            editor: &Entity<EditorWindow>,
            key: FieldKey,
            cx: &mut gpui::VisualTestContext,
        ) -> String {
            editor.read_with(cx, |editor, cx| {
                editor.field(key).unwrap().read(cx).text().to_string()
            })
        }

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        let keys = [
            FieldKey::CaptionText(0),
            FieldKey::CaptionStart(0),
            FieldKey::CaptionEnd(0),
            FieldKey::CaptionText(1),
            FieldKey::KeyboardText(0),
            FieldKey::KeyboardEnd(0),
            FieldKey::SyncOffset(0, OffsetKind::Mic),
        ];
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("fields".into(), window, cx);
            editor.project.timeline = Some(TimelineConfiguration {
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: vec![
                    serde_json::from_value(serde_json::json!({
                        "id": "caption",
                        "start": 1.25,
                        "end": 3.5,
                        "text": "Hello",
                    }))
                    .unwrap(),
                ],
                keyboard_segments: vec![
                    serde_json::from_value(serde_json::json!({
                        "id": "keys",
                        "start": 0.5,
                        "end": 2.0,
                        "displayText": "Cmd K",
                    }))
                    .unwrap(),
                ],
                audio_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            });
            for key in keys {
                editor.ensure_field(key, window, cx);
            }
            editor.sync_fields(window, cx);
        });
        let texts = keys.map(|key| text(&editor, key, cx));
        assert_eq!(texts, ["Hello", "1.25", "3.50", "", "Cmd K", "2.00", "0"]);

        // An unchanged value leaves the field, and its selection, alone.
        let caption = editor.read_with(cx, |editor, _| {
            editor.field(FieldKey::CaptionText(0)).unwrap().clone()
        });
        caption.update(cx, |input, cx| input.select_all_text(cx));
        editor.update_in(cx, |editor, window, cx| editor.sync_fields(window, cx));
        assert_eq!(caption.read_with(cx, |input, _| input.selection()), 0..5);

        // A moved value is rewritten, except into the field being typed in.
        let start_focus = editor.read_with(cx, |editor, cx| {
            editor
                .field(FieldKey::CaptionStart(0))
                .unwrap()
                .read(cx)
                .focus_handle()
        });
        editor.update_in(cx, |editor, window, cx| {
            window.focus(&start_focus, cx);
            let segment = &mut editor.project.timeline.as_mut().unwrap().caption_segments[0];
            segment.start = 2.;
            segment.text = "Bye".into();
            editor.sync_fields(window, cx);
        });
        assert_eq!(text(&editor, FieldKey::CaptionText(0), cx), "Bye");
        assert_eq!(caption.read_with(cx, |input, _| input.selection()), 3..3);
        assert_eq!(text(&editor, FieldKey::CaptionStart(0), cx), "1.25");
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn visible_field_sync_leaves_hidden_fields_until_they_are_visible(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::editor_panels::FieldKey;

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        let visible = [
            FieldKey::CaptionText(0),
            FieldKey::CaptionStart(0),
            FieldKey::CaptionEnd(0),
        ];
        let hidden = [
            FieldKey::CaptionText(1),
            FieldKey::CaptionStart(1),
            FieldKey::CaptionEnd(1),
        ];
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("fields".into(), window, cx);
            set_caption_timeline(editor, &[("first", 1.25, 3.5), ("second", 4., 6.)]);
            for key in visible.into_iter().chain(hidden) {
                editor.ensure_field(key, window, cx);
            }
            editor.sync_fields(window, cx);
        });
        assert_eq!(
            hidden.map(|key| field_text(&editor, key, cx)),
            ["caption second", "4.00", "6.00"]
        );

        // A hidden field is not touched by a sync that only lists the visible
        // caption, even after its value moved.
        editor.update_in(cx, |editor, window, cx| {
            let segment = &mut editor.project.timeline.as_mut().unwrap().caption_segments[1];
            segment.text = "caught up".into();
            segment.start = 5.;
            segment.end = 7.;
            editor.sync_visible_fields(&visible, window, cx);
        });
        assert_eq!(
            hidden.map(|key| field_text(&editor, key, cx)),
            ["caption second", "4.00", "6.00"]
        );

        // Becoming visible lists it again, and it catches up then.
        editor.update_in(cx, |editor, window, cx| {
            editor.sync_visible_fields(&hidden, window, cx);
        });
        assert_eq!(
            hidden.map(|key| field_text(&editor, key, cx)),
            ["caught up", "5.00", "7.00"]
        );

        // The all-fields path still catches every hidden field up, which is
        // the old behaviour the benchmark compares against.
        editor.update_in(cx, |editor, window, cx| {
            editor.project.timeline.as_mut().unwrap().caption_segments[1].text = "all".into();
            editor.sync_fields(window, cx);
        });
        assert_eq!(field_text(&editor, FieldKey::CaptionText(1), cx), "all");
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn visible_field_sync_never_overwrites_a_focused_field(cx: &mut gpui::TestAppContext) {
        use crate::editor_panels::FieldKey;

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        let visible = [
            FieldKey::CaptionText(0),
            FieldKey::CaptionStart(0),
            FieldKey::CaptionEnd(0),
        ];
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("fields".into(), window, cx);
            set_caption_timeline(editor, &[("first", 1.25, 3.5)]);
            for key in visible {
                editor.ensure_field(key, window, cx);
            }
            editor.sync_fields(window, cx);
        });
        let start_focus = editor.read_with(cx, |editor, cx| {
            editor
                .field(FieldKey::CaptionStart(0))
                .unwrap()
                .read(cx)
                .focus_handle()
        });

        // The visible caption moved, but its start box is being typed into.
        editor.update_in(cx, |editor, window, cx| {
            window.focus(&start_focus, cx);
            let segment = &mut editor.project.timeline.as_mut().unwrap().caption_segments[0];
            segment.start = 2.;
            segment.text = "Bye".into();
            editor.sync_visible_fields(&visible, window, cx);
        });
        assert_eq!(field_text(&editor, FieldKey::CaptionText(0), cx), "Bye");
        assert_eq!(field_text(&editor, FieldKey::CaptionStart(0), cx), "1.25");
    }

    // gpui's test windows have no platform window handle on macOS or Windows, which the editor needs.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn prepare_sidebar_fields_syncs_only_the_selected_caption_and_the_crop(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{
            editor_crop::{CropBounds, CropField, CropState},
            editor_panels::FieldKey,
        };

        let project = tempfile::tempdir().unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx
            .add_window_view(move |window, cx| EditorWindow::new(project_path.clone(), window, cx));
        let caption0 = [
            FieldKey::CaptionText(0),
            FieldKey::CaptionStart(0),
            FieldKey::CaptionEnd(0),
        ];
        let caption1 = [
            FieldKey::CaptionText(1),
            FieldKey::CaptionStart(1),
            FieldKey::CaptionEnd(1),
        ];
        let crop_fields = [
            FieldKey::Crop(CropField::Width),
            FieldKey::Crop(CropField::Height),
            FieldKey::Crop(CropField::X),
            FieldKey::Crop(CropField::Y),
        ];
        editor.update_in(cx, |editor, window, cx| {
            editor.set_error("fields".into(), window, cx);
            set_caption_timeline(editor, &[("first", 1.25, 3.5), ("second", 4., 6.)]);
            // Both captions were selected at some point, so both sets of
            // fields exist and start in sync.
            for key in caption0.into_iter().chain(caption1) {
                editor.ensure_field(key, window, cx);
            }
            editor.sync_fields(window, cx);
            editor.crop = Some(CropState::new(
                (1920, 1080),
                (510., 331.),
                CropBounds::new(96., 54., 960., 540.),
            ));
            editor.selection = Some(Selection::single(TrackKind::Caption, 0));
        });
        assert_eq!(
            caption1.map(|key| field_text(&editor, key, cx)),
            ["caption second", "4.00", "6.00"]
        );

        // Move both captions, then run the production prepare path. It draws
        // caption 0 and the crop dialog, so caption 1 stays behind.
        editor.update_in(cx, |editor, window, cx| {
            let timeline = editor.project.timeline.as_mut().unwrap();
            timeline.caption_segments[0].text = "visible".into();
            timeline.caption_segments[0].start = 1.5;
            timeline.caption_segments[0].end = 3.0;
            timeline.caption_segments[1].text = "hidden".into();
            editor.prepare_sidebar_fields(window, cx);
        });
        assert_eq!(field_text(&editor, FieldKey::CaptionText(0), cx), "visible");
        assert_eq!(field_text(&editor, FieldKey::CaptionStart(0), cx), "1.50");
        assert_eq!(field_text(&editor, FieldKey::CaptionEnd(0), cx), "3.00");
        assert_eq!(
            field_text(&editor, FieldKey::CaptionText(1), cx),
            "caption second"
        );

        // The crop boxes are part of the visible set.
        let crop = editor.read_with(cx, |editor, _| editor.crop.as_ref().unwrap().real());
        assert_eq!(
            crop_fields.map(|key| {
                let FieldKey::Crop(_) = key else {
                    unreachable!()
                };
                field_text(&editor, key, cx)
            }),
            crop_fields.map(|key| {
                let FieldKey::Crop(field) = key else {
                    unreachable!()
                };
                crate::ui::format_number(field.read(crop))
            })
        );

        // Selecting caption 1 makes it visible, and it catches up.
        editor.update_in(cx, |editor, window, cx| {
            editor.selection = Some(Selection::single(TrackKind::Caption, 1));
            editor.prepare_sidebar_fields(window, cx);
        });
        assert_eq!(field_text(&editor, FieldKey::CaptionText(1), cx), "hidden");

        // The crop dialog is independent of the timeline: its four fields
        // still sync through the early-return path.
        editor.update_in(cx, |editor, window, cx| {
            editor.project.timeline = None;
            editor.crop = Some(CropState::new(
                (1920, 1080),
                (510., 331.),
                CropBounds::new(10., 20., 320., 480.),
            ));
            editor.prepare_sidebar_fields(window, cx);
        });
        let crop = editor.read_with(cx, |editor, _| editor.crop.as_ref().unwrap().real());
        assert_eq!(
            crop_fields.map(|key| {
                let FieldKey::Crop(_) = key else {
                    unreachable!()
                };
                field_text(&editor, key, cx)
            }),
            crop_fields.map(|key| {
                let FieldKey::Crop(field) = key else {
                    unreachable!()
                };
                crate::ui::format_number(field.read(crop))
            })
        );
    }

    /// `default_editor_preview_resolution()` is asserted to be 1248x702 in the
    /// Tauri app itself (`lib.rs:192-194`); the render size of a display
    /// recording follows from it.
    #[test]
    fn preview_resolution_matches_the_tauri_editor() {
        let base = default_preview_resolution();
        assert_eq!((base.x, base.y), (1248, 702));
        assert_eq!(
            preview_resolution(crate::store::EditorPreviewQuality::Full),
            XY::new(1920, 1080)
        );
        assert_eq!(
            preview_resolution(crate::store::EditorPreviewQuality::Quarter),
            XY::new(480, 270)
        );
    }

    #[test]
    fn a_half_frame_on_a_retina_canvas_is_redrawn_until_the_canvas_size_lands() {
        let mut project = ProjectConfiguration::default();
        let options = cap_rendering::RenderOptions {
            camera_size: None,
            screen_size: XY::new(3024, 1964),
            preserve_screen_alpha: false,
        };
        for padding in [0.0, 10.0, 30.0] {
            project.background.padding = padding;
            let half = cap_rendering::ProjectUniforms::get_output_size(
                &options,
                &project,
                default_preview_resolution(),
            );
            let half = (half.0 as f32, half.1 as f32);
            for logical in [(640., 400.), (1018., 702.), (1436., 933.), (2560., 1440.)] {
                let (width, height) = letterbox(logical, half);
                let canvas = [(width * 2.).round() as u32, (height * 2.).round() as u32];
                assert!(
                    sharp_preview_needed(canvas, half),
                    "{padding} {logical:?}: a 2x canvas magnifies the Half frame"
                );
                let sharp = cap_rendering::ProjectUniforms::get_output_size(
                    &options,
                    &project,
                    XY::new(canvas[0], canvas[1]),
                );
                assert!(
                    !sharp_preview_needed(canvas, (sharp.0 as f32, sharp.1 as f32)),
                    "{padding} {logical:?}: {sharp:?} must cover {canvas:?} or the redraw repeats"
                );
            }
        }
    }

    #[test]
    fn a_request_past_the_end_counts_as_answered_by_the_last_frame() {
        assert_eq!(last_preview_frame(0.0), None);
        assert_eq!(last_preview_frame(1.0), Some(59));
        assert_eq!(last_preview_frame(1.01), Some(60));
    }

    #[test]
    fn a_frame_drawn_at_or_above_the_canvas_size_needs_no_redraw() {
        assert!(!sharp_preview_needed([1200, 700], (1248., 702.)));
        assert!(!sharp_preview_needed([1000, 650], (1018., 702.)));
        assert!(!sharp_preview_needed([0, 0], (1018., 702.)));
        assert!(sharp_preview_needed([1436, 990], (1018., 702.)));
    }

    #[test]
    fn letterbox_fits_a_wide_frame_by_width() {
        // A 1080x702 frame (aspect 1.538) in a 1000x900 container (aspect
        // 1.117 after padding): the frame is wider, so width wins.
        let (width, height) = letterbox((1000., 900.), (1080., 702.));
        assert_eq!(width, 992.);
        assert!((height - 992. / (1080. / 702.)).abs() < 0.001);
        assert!(height <= 892.);
    }

    #[test]
    fn letterbox_fits_a_tall_frame_by_height() {
        // A 720x1280 frame in a wide container: height wins.
        let (width, height) = letterbox((1000., 400.), (720., 1280.));
        assert_eq!(height, 392.);
        assert!((width - 392. * (720. / 1280.)).abs() < 0.001);
        assert!(width <= 992.);
    }

    #[test]
    fn letterbox_never_goes_negative() {
        // A container smaller than its own padding.
        let (width, height) = letterbox((4., 2.), (1920., 1080.));
        assert_eq!((width, height), (0., 0.));
    }

    #[test]
    fn letterbox_falls_back_to_the_container_aspect_for_a_degenerate_frame() {
        let (width, height) = letterbox((1000., 500.), (0., 0.));
        assert_eq!(width, 992.);
        assert!((width / height - 992. / 492.).abs() < 0.001);
    }

    #[test]
    fn animated_frame_layout_does_not_invalidate_editor_during_playback() {
        assert!(!frame_layout_requires_editor_invalidation(
            false, true, true, false
        ));
        assert!(!frame_layout_requires_editor_invalidation(
            false, true, false, false
        ));
        assert!(!frame_layout_requires_editor_invalidation(
            false, false, false, false
        ));
        assert!(frame_layout_requires_editor_invalidation(
            false, false, true, false
        ));
        assert!(frame_layout_requires_editor_invalidation(
            true, true, true, false
        ));
        assert!(frame_layout_requires_editor_invalidation(
            false, true, false, true
        ));
        assert!(frame_layout_requires_editor_invalidation(
            false, true, true, true
        ));
    }

    /// Every caption's box is a canvas hit target, so a change to it rebuilds
    /// the editor while the overlay is live, and not while the pointer is
    /// elsewhere.
    /// A sentence longer than the room for it is squeezed to fit, every key
    /// landing inside the clip with its start before its end.
    #[test]
    fn typed_keys_longer_than_the_room_are_squeezed_in() {
        let runs = cap_project::manual_key_runs("hello world", "keys");
        let requested = runs.last().map(|run| run.offset + run.length).unwrap();
        assert!(requested > 2.0);
        let spans = manual_run_spans(&runs, 0.0, 2.0);
        assert_eq!(spans.len(), runs.len());
        for (start, end) in &spans {
            assert!(
                *start >= 0.0 && start < end && *end <= 2.0 + 1e-9,
                "{start} {end}"
            );
        }
        assert!((spans.last().unwrap().1 - 2.0).abs() < 1e-9);
        // With room to spare, nothing is stretched.
        let roomy = manual_run_spans(&runs, 1.0, 100.0);
        assert!((roomy[0].1 - roomy[0].0 - runs[0].length).abs() < 1e-9);
    }

    /// A long sentence squeezed into a short span keeps every letter: each
    /// press lands inside its squeezed key, and none is moved when the run
    /// had room.
    /// Retyping a hand-made key with more text than its room can hold
    /// types faster instead of dropping the letters past its end, and text
    /// that fits keeps its natural pace.
    #[test]
    fn retyped_keys_fit_every_press_inside_the_key() {
        let text = "the quick brown fox jumps over";
        let span = 2.0;
        let keys = fit_manual_keys(cap_project::manual_key_presses(text), span);
        assert_eq!(keys.len(), text.chars().count());
        assert!(cap_project::manual_key_length(&keys) <= span + 1e-9);
        assert!(keys.iter().all(|key| key.time_offset / 1000.0 < span));
        let offsets = |keys: &[cap_project::KeyPressDisplay]| -> Vec<f64> {
            keys.iter().map(|key| key.time_offset).collect()
        };
        let roomy = fit_manual_keys(cap_project::manual_key_presses("hi"), span);
        assert_eq!(
            offsets(&roomy),
            offsets(&cap_project::manual_key_presses("hi"))
        );
    }

    #[test]
    fn squeezed_typed_keys_keep_every_press_inside_their_span() {
        let runs = cap_project::manual_key_runs("the quick brown fox jumps over", "sentence");
        let spans = manual_run_spans(&runs, 0.0, 2.0);
        for (run, &(start, end)) in runs.iter().zip(&spans) {
            let keys = manual_run_keys(run, end - start);
            assert_eq!(keys.len(), cap_project::manual_key_presses(&run.text).len());
            for key in &keys {
                assert!(
                    start + key.time_offset / 1000.0 <= end + 1e-9,
                    "{} past {end}",
                    start + key.time_offset / 1000.0
                );
            }
        }
        let run = &runs[0];
        let unscaled = cap_project::manual_key_presses(&run.text);
        let roomy = manual_run_keys(run, run.length);
        assert!(
            roomy
                .iter()
                .zip(&unscaled)
                .all(|(a, b)| a.time_offset == b.time_offset)
        );
    }

    #[test]
    fn a_caption_box_changes_the_canvas_layout_only_while_the_overlay_is_live() {
        let base = FrameLayout {
            display_content: [0., 0., 1920., 1080.],
            display: [0., 0., 1920., 1080.],
            camera: None,
            output_size: [1920, 1080],
            caption: None,
        };
        let preset = |bounds| FrameLayout {
            caption: Some(cap_rendering::CaptionFrameBox::new(bounds, "bottom-center")),
            ..base
        };
        let manual = |bounds| FrameLayout {
            caption: Some(cap_rendering::CaptionFrameBox::new(bounds, "manual")),
            ..base
        };
        assert_ne!(canvas_hit_layout(preset([0., 0., 10., 10.]), true), base);
        assert_ne!(
            canvas_hit_layout(preset([0., 0., 10., 10.]), true),
            canvas_hit_layout(preset([5., 5., 50., 20.]), true)
        );
        assert_eq!(
            canvas_hit_layout(preset([0., 0., 10., 10.]), false),
            canvas_hit_layout(preset([5., 5., 50., 20.]), false)
        );
        assert_ne!(
            canvas_hit_layout(manual([0., 0., 10., 10.]), true),
            canvas_hit_layout(manual([5., 5., 50., 20.]), true)
        );
        assert_ne!(canvas_hit_layout(manual([0., 0., 10., 10.]), true), base);
        assert_eq!(
            canvas_hit_layout(manual([0., 0., 10., 10.]), false),
            canvas_hit_layout(manual([5., 5., 50., 20.]), false)
        );
    }

    /// Every failure `EditorInstance::new` would return, plus the one it would
    /// panic on, has to come back as a message.
    #[test]
    fn preflight_rejects_a_missing_bundle() {
        let error = preflight(std::path::Path::new("/nonexistent/nope.cap")).unwrap_err();
        assert!(error.contains("not found"), "{error}");
    }

    #[test]
    fn preflight_rejects_a_bundle_with_no_meta() {
        let dir =
            std::env::temp_dir().join(format!("cap-gpui-preflight-{}.cap", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let error = preflight(&dir).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(error.contains("recording meta"), "{error}");
    }

    // -- Playback ------------------------------------------------------------

    /// `isAtEnd()` is `total > 0 && total - playbackTime <= 0.1`
    /// (`Player.tsx:156-159`) -- the 0.1s slack is what stops the button from
    /// showing Pause over a playhead that has nowhere left to go, and it is
    /// what auto-stops playback before the engine's own end.
    #[test]
    fn end_of_media_uses_the_sources_tenth_of_a_second() {
        assert!(!is_at_end(0.0, 0.0), "an empty project is never at the end");
        assert!(!is_at_end(10.0, 9.89));
        assert!(is_at_end(10.0, 9.9));
        assert!(is_at_end(10.0, 10.0));
        // Overshoot -- the engine can report a frame past the timeline end.
        assert!(is_at_end(10.0, 10.4));
    }

    /// The play-press glitch: `playing` flips immediately, but the anchor
    /// instant still dates from the *previous* epoch (a seek echo, or the last
    /// run's final frame -- measured at 206ms and 1081ms in the probe run).
    /// Extrapolating from it drew the playhead up to 0.25s ahead and the
    /// engine's first sample snapped it back. A sample from a previous epoch
    /// must never anchor the drawn line.
    #[test]
    fn playhead_never_extrapolates_before_the_epochs_first_sample() {
        // Freshly pressed play, stale anchor: hold the line still.
        assert_eq!(playhead_extrapolation(true, false, 0.206, 1.0), 0.0);
        assert_eq!(playhead_extrapolation(true, false, 1.081, 2.0), 0.0);
        // Paused, no matter what the anchor says.
        assert_eq!(playhead_extrapolation(false, true, 0.5, 1.0), 0.0);
        assert_eq!(playhead_extrapolation(false, false, 0.5, 3.0), 0.0);
    }

    /// Once the epoch is live the line glides by the wall clock between
    /// samples, capped so a render stall cannot run it far ahead.
    #[test]
    fn playhead_extrapolation_tracks_the_wall_clock_and_caps() {
        assert_eq!(playhead_extrapolation(true, true, 0.016, 1.0), 0.016);
        assert_eq!(
            playhead_extrapolation(true, true, 3.0, 1.0),
            MAX_PLAYHEAD_EXTRAPOLATION
        );
        // A clock hiccup must not pull the playhead backwards.
        assert_eq!(playhead_extrapolation(true, true, -0.01, 1.0), 0.0);
    }

    #[test]
    fn timeline_rows_are_reused_across_playhead_and_ghost_line_moves() {
        let mut view = TimelineView {
            hovered_track: Some(TrackKind::Clip),
            preview_time: Some(2.0),
            ..TimelineView::default()
        };
        let built = timeline_rows_key(view, false);

        view.playhead = 7.5;
        view.preview_time = Some(3.0);
        assert_eq!(timeline_rows_key(view, false), built);
        view.preview_time = None;
        assert_eq!(timeline_rows_key(view, false), built);

        view.transform.position += 1.0;
        assert_ne!(timeline_rows_key(view, false), built);
    }

    #[test]
    fn the_transport_redraws_only_for_what_it_shows() {
        let view = TimelineView {
            transform: Transform {
                zoom: 20.0,
                position: 0.0,
            },
            ..TimelineView::default()
        };
        let drawn = transport_clock(view, 12.1, false);
        assert_eq!(transport_clock(view, 12.9, false), drawn);
        assert_ne!(transport_clock(view, 13.0, false), drawn);
        assert_ne!(transport_clock(view, 12.5, true), drawn);

        let mut hovered = view;
        hovered.preview_time = Some(4.2);
        assert_ne!(transport_clock(hovered, 12.5, false), drawn);

        let mut zoomed = view;
        zoomed.transform.zoom /= 1.1;
        assert_ne!(transport_clock(zoomed, 12.5, false), drawn);
    }

    #[test]
    fn a_create_ghost_rebuilds_the_rows_as_the_pointer_moves() {
        for track in [TrackKind::Zoom, TrackKind::ThreeD] {
            let mut view = TimelineView {
                hovered_track: Some(track),
                preview_time: Some(2.0),
                ..TimelineView::default()
            };
            let built = timeline_rows_key(view, false);
            view.preview_time = Some(2.5);
            assert_ne!(timeline_rows_key(view, false), built, "{track:?}");
        }
    }

    #[test]
    fn the_rows_rebuild_when_the_overlay_moves_in_or_out_of_them() {
        let view = TimelineView::default();
        assert_ne!(
            timeline_rows_key(view, true),
            timeline_rows_key(view, false)
        );
    }

    #[test]
    fn playhead_extrapolation_runs_at_the_preview_speed() {
        assert_eq!(playhead_extrapolation(true, true, 0.016, 2.0), 0.032);
        assert_eq!(playhead_extrapolation(true, true, 0.016, 0.5), 0.008);
        assert_eq!(
            playhead_extrapolation(true, true, 3.0, 3.0),
            MAX_PLAYHEAD_EXTRAPOLATION * 3.0
        );
    }

    #[test]
    fn preview_speed_shortcuts_follow_the_typed_angle_brackets() {
        let keystroke =
            |key: &str, key_char: Option<&str>, modifiers: gpui::Modifiers| gpui::Keystroke {
                modifiers,
                key: key.into(),
                key_char: key_char.map(Into::into),
            };
        let shift = gpui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let none = gpui::Modifiers::default();
        assert_eq!(
            preview_speed_shortcut(&keystroke(".", Some(">"), shift)),
            Some(true)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(",", Some("<"), shift)),
            Some(false)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(".", None, shift)),
            Some(true)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(",", None, shift)),
            Some(false)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke("<", Some("<"), none)),
            Some(false)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke("<", Some(">"), shift)),
            Some(true)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(">", None, shift)),
            Some(true)
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(".", Some(":"), shift)),
            None
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(".", Some("."), none)),
            None
        );
        assert_eq!(
            preview_speed_shortcut(&keystroke(",", Some(","), none)),
            None
        );
        for modifiers in [
            gpui::Modifiers {
                platform: true,
                shift: true,
                ..Default::default()
            },
            gpui::Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            gpui::Modifiers {
                alt: true,
                shift: true,
                ..Default::default()
            },
        ] {
            assert_eq!(
                preview_speed_shortcut(&keystroke(".", Some(">"), modifiers)),
                None
            );
        }
        for key in ["space", "s", "c", "up", "down", "home", "end", "delete"] {
            let parsed = gpui::Keystroke::parse(key).unwrap();
            assert_eq!(preview_speed_shortcut(&parsed), None, "{key}");
            assert!(!is_playback_shortcut(
                &keystroke(".", Some(">"), shift),
                false,
                false
            ));
        }
    }

    /// A paused seek stores exactly the time its engine echo carries, so the
    /// echo's `playhead_changed` returns before rebuilding the editor again.
    #[test]
    fn paused_seek_lands_where_its_echo_does() {
        for frame in 0..=EDITOR_PREVIEW_FPS * 3600 {
            let time = (frame as f64 + 0.37) / EDITOR_PREVIEW_FPS as f64;
            let seeked = seeked_playhead(time, frame, false);
            assert_eq!(seeked, frame_seconds(frame));
            assert!((frame_seconds(frame) - seeked).abs() < f64::EPSILON);
        }
        assert_eq!(seeked_playhead(1.234, 74, true), 1.234);
    }

    /// The perf gate's line. `frames` is what reached the window, `dropped`
    /// what the pump refused, and the rate is measured on *painted* frames.
    #[test]
    fn stats_report_is_a_rate_over_the_run() {
        let before = StatsSnapshot::default();
        let after = StatsSnapshot {
            rendered: 620,
            dropped: 20,
            presented: 600,
            painted: 600,
            painted_frames: 300,
            convert_nanos: 600 * 1_500_000,
            convert_samples: 600,
        };
        let delta = after.since(before);
        assert_eq!(delta.convert_micros(), 1500.0);
        let report = delta.report(10.0);
        assert!(report.contains("painted_frames=300 paint_submitted_fps=30.0"));
        assert!(
            report.starts_with("playback fps=60.0 frames=600 dropped=20"),
            "{report}"
        );
        // The rate is delivered frames, never paints -- the window repaints
        // for the clock and the playhead too.
        let noisy_paints = StatsSnapshot {
            painted: 5_000,
            ..after
        }
        .since(before);
        assert!(
            noisy_paints.report(10.0).starts_with("playback fps=60.0 "),
            "paints must not inflate the frame rate"
        );
    }

    #[test]
    fn a_lone_collision_replaces_the_unpainted_frame_as_before() {
        let mut waiting = WaitingFrame::default();
        assert_eq!(waiting.arrive(1, true, false), [None, Some(1)]);
        assert_eq!(waiting.arrive(2, true, true), [None, Some(2)]);
        assert!(!waiting.is_some());
        for frame in 3..3 + COLLISION_WINDOW {
            assert_eq!(waiting.arrive(frame, true, false), [None, Some(frame)]);
        }
        let later = 3 + COLLISION_WINDOW;
        assert_eq!(waiting.arrive(later, true, true), [None, Some(later)]);
        assert!(!waiting.is_some());
        assert_eq!(
            waiting.arrive(later + 1, true, false),
            [None, Some(later + 1)]
        );
        assert_eq!(waiting.arrive(later + 2, true, true), [None, None]);
        assert!(waiting.is_some());
    }

    #[test]
    fn a_repeated_collision_waits_for_the_paint() {
        let mut waiting = WaitingFrame::default();
        assert_eq!(waiting.arrive(1, true, true), [None, Some(1)]);
        assert_eq!(waiting.arrive(2, true, false), [None, Some(2)]);
        assert_eq!(waiting.arrive(3, true, true), [None, None]);
        assert!(waiting.is_some());
        assert_eq!(waiting.take(), Some(3));
        assert_eq!(waiting.arrive(4, true, true), [None, None]);
        assert_eq!(waiting.take(), Some(4));
        assert_eq!(waiting.take(), None);
    }

    #[test]
    fn a_third_arrival_shows_the_waiting_frame_and_waits_in_its_place() {
        let mut waiting = WaitingFrame::default();
        assert_eq!(waiting.arrive(1, true, true), [None, Some(1)]);
        assert_eq!(waiting.arrive(2, true, true), [None, None]);
        assert_eq!(waiting.arrive(3, true, true), [Some(2), None]);
        assert_eq!(waiting.arrive(4, true, false), [Some(3), None]);
        assert_eq!(waiting.take(), Some(4));
    }

    #[test]
    fn frames_that_may_not_wait_follow_the_waiting_one_and_forget_collisions() {
        let mut waiting = WaitingFrame::default();
        assert_eq!(waiting.arrive(1, true, true), [None, Some(1)]);
        assert_eq!(waiting.arrive(2, true, true), [None, None]);
        assert_eq!(waiting.arrive(3, false, true), [Some(2), Some(3)]);
        assert!(!waiting.is_some());
        assert_eq!(waiting.arrive(4, true, true), [None, Some(4)]);
        assert!(!waiting.is_some());
    }

    /// Frames arrive in order and every frame handed back is in order too,
    /// whatever the paints do: nothing is shown twice, out of turn or left
    /// behind.
    #[test]
    fn waiting_never_reorders_duplicates_or_loses_frames() {
        let mut waiting = WaitingFrame::default();
        let mut shown = Vec::new();
        let mut unpainted = false;
        let mut state = 0x9e37_79b9_u32;
        for frame in 0..10_000_u32 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if state >> 30 != 0 {
                unpainted = false;
                if let Some(next) = waiting.take() {
                    shown.push(next);
                    unpainted = true;
                }
            }
            let may_wait = (state >> 20) & 7 != 0;
            for next in waiting
                .arrive(frame, may_wait, unpainted)
                .into_iter()
                .flatten()
            {
                shown.push(next);
                unpainted = true;
            }
        }
        shown.extend(waiting.take());
        assert_eq!(shown, (0..10_000).collect::<Vec<_>>());
    }

    #[test]
    fn painted_frames_exclude_repaints_and_frames_replaced_before_paint() {
        let stats = PumpStats::default();
        stats.record_paint(1);
        stats.record_paint(1);
        let before = stats.snapshot();
        stats.record_paint(4);
        stats.record_paint(4);
        stats.record_paint(5);
        let after = stats.snapshot();
        assert_eq!(after.painted, 5);
        assert_eq!(after.painted_frames, 3);
        assert_eq!(after.since(before).painted_frames, 2);
    }

    /// Playhead seconds come from the engine's frame number over the app's
    /// FPS -- `payload.playhead_position / FPS` (`Editor.tsx:485`).
    #[test]
    fn playhead_seconds_are_frames_over_fps() {
        assert_eq!(90.0 / EDITOR_PREVIEW_FPS as f64, 1.5);
        // And a seek rounds to the nearest frame, as `seekPlayheadTo` does.
        assert_eq!((1.5051 * EDITOR_PREVIEW_FPS as f64).round() as u32, 90);
    }

    /// The desired-state transport: a play is always a seek plus a start, a
    /// seek always bumps the generation (so seeking to the frame you are on
    /// still re-renders), and a pause moves nothing else.
    #[test]
    fn transport_desired_state_tracks_the_sources_call_order() {
        let (handle, driver, _engine_stopped_rx) = transport();
        let read = || {
            *driver
                .desired
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        assert_eq!(read(), Desired::default());

        handle.play_from(120);
        let after_play = read();
        assert!(after_play.playing);
        assert_eq!(after_play.seek, Some(120));
        assert_eq!(after_play.seek_gen, 1);

        handle.pause();
        let after_pause = read();
        assert!(!after_pause.playing);
        assert_eq!(
            after_pause.seek,
            Some(120),
            "pause does not move the playhead"
        );
        assert_eq!(after_pause.seek_gen, 1);

        handle.seek(120);
        assert_eq!(read().seek_gen, 2, "a repeat seek still re-applies");
        assert!(!read().playing);
    }

    /// The row-padding + BGRA conversion, on a frame shaped like a real one:
    /// wgpu pads 1080 * 4 = 4320 up to 4352.
    #[test]
    fn frame_image_unpads_and_swaps_channels() {
        let width = 3u32;
        let height = 2u32;
        let padded = 16u32; // > width * 4, as wgpu's 256-byte alignment gives
        let mut data = vec![0u8; padded as usize * height as usize];
        for row in 0..height as usize {
            for column in 0..width as usize {
                let base = row * padded as usize + column * 4;
                // RGBA in, distinct per channel.
                data[base] = 10;
                data[base + 1] = 20;
                data[base + 2] = 30;
                data[base + 3] = 255;
            }
            // Padding bytes that must not survive.
            for byte in data
                .iter_mut()
                .skip(row * padded as usize + width as usize * 4)
                .take(padded as usize - width as usize * 4)
            {
                *byte = 99;
            }
        }

        let frame = RenderedFrame {
            data: Arc::new(data),
            width,
            height,
            padded_bytes_per_row: padded,
            frame_number: 0,
            target_time_ns: 0,
        };
        let image = frame_image(&frame).expect("frame converts");
        assert_eq!(image.size(0).width.0 as u32, width);
        assert_eq!(image.size(0).height.0 as u32, height);
        let bytes = image.as_bytes(0).expect("single frame");
        assert_eq!(bytes.len(), (width * height * 4) as usize);
        // BGRA out: the red and blue channels are swapped, no 99 anywhere.
        assert_eq!(&bytes[0..4], &[30, 20, 10, 255]);
        assert!(!bytes.contains(&99));
    }

    #[cfg(not(target_os = "macos"))]
    fn padded_frame(width: u32, height: u32, padded: u32, rows: usize) -> RenderedFrame {
        RenderedFrame {
            data: Arc::new((0..padded as usize * rows).map(|i| i as u8).collect()),
            width,
            height,
            padded_bytes_per_row: padded,
            frame_number: 7,
            target_time_ns: 0,
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_streamed_frame_keeps_its_padded_rows_and_moves_an_unshared_buffer() {
        let stream = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        let frame = padded_frame(1080, 2, 4352, 2);
        let expected = frame.data.as_ref().clone();
        let buffer = frame.data.as_ptr();
        assert!(frame_can_stream(&frame));
        assert!(stream_frame(&stream, frame));

        let current = stream.current().expect("the stream holds the frame");
        assert_eq!(current.size().width.0, 1080);
        assert_eq!(current.size().height.0, 2);
        assert_eq!(current.stride(), 4352);
        assert_eq!(current.bytes(), expected.as_slice());
        assert_eq!(current.bytes().as_ptr(), buffer);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_streamed_frame_whose_buffer_is_shared_is_copied() {
        let stream = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        let frame = padded_frame(64, 2, 256, 2);
        let held = Arc::clone(&frame.data);
        assert!(stream_frame(&stream, frame));

        let current = stream.current().expect("the stream holds the frame");
        assert_eq!(current.bytes(), held.as_slice());
        assert_ne!(current.bytes().as_ptr(), held.as_ptr());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_frame_without_its_rows_leaves_the_stream_as_it_was() {
        let stream = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        assert!(stream_frame(&stream, padded_frame(64, 2, 256, 2)));
        let shown = stream.current().expect("the stream holds the frame");

        for refused in [
            padded_frame(64, 2, 256, 1),
            padded_frame(64, 2, 252, 2),
            padded_frame(64, 2, 258, 2),
            padded_frame(0, 2, 256, 2),
            padded_frame(64, 0, 256, 2),
        ] {
            assert!(!frame_can_stream(&refused));
            assert!(!stream_frame(&stream, refused));
            let current = stream.current().expect("the stream still holds a frame");
            assert_eq!(current.generation(), shown.generation());
            assert_eq!(current.bytes(), shown.bytes());
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn only_windows_on_the_cpu_takes_the_preview_as_images() {
        let specs = |software: bool, name: &str| {
            Some(gpui::GpuSpecs {
                is_software_emulated: software,
                device_name: name.into(),
                driver_name: String::new(),
                driver_info: String::new(),
            })
        };
        let windows = cfg!(target_os = "windows");
        assert_eq!(
            preview_as_image(specs(false, "Microsoft Basic Render Driver")),
            windows
        );
        assert_eq!(
            preview_as_image(specs(true, "Microsoft Basic Render Driver")),
            windows
        );
        assert_eq!(
            preview_as_image(specs(true, "llvmpipe (LLVM 20.1.2, 256 bits)")),
            windows
        );
        assert!(!preview_as_image(specs(false, "NVIDIA GeForce RTX 4090")));
        assert!(!preview_as_image(specs(false, "AMD Radeon(TM) Graphics")));
        assert!(!preview_as_image(None));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod add_caption_ui_tests {
    use gpui::{AppContext, Context, Entity, IntoElement, Render, Window, div};

    use crate::editor_window::EditorWindow;

    struct View {
        editor: Entity<EditorWindow>,
        _project: tempfile::TempDir,
    }

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn fixture(
        cx: &mut gpui::TestAppContext,
        captions: serde_json::Value,
    ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| EditorWindow::new(path, window, cx));
            editor.update(cx, |editor, _| {
                editor.project = serde_json::from_value(serde_json::json!({
                    "timeline": {
                        "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0 }],
                        "zoomSegments": []
                    },
                    "captions": captions
                }))
                .unwrap();
                editor.clip_display_durations = vec![10.0];
                editor.total = 10.0;
                cap_project::synchronize_captions(&mut editor.project, &[10.0]);
            });
            View {
                editor,
                _project: directory,
            }
        });
        (view.read_with(cx, |view, _| view.editor.clone()), cx)
    }

    fn texts(editor: &mut EditorWindow) -> Vec<(String, f64, f64)> {
        cap_project::synchronize_captions(&mut editor.project, &[10.0]);
        editor
            .project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .map(|segment| (segment.text.clone(), segment.start, segment.end))
            .collect()
    }

    #[gpui::test]
    fn the_playhead_caption_takes_the_next_free_gap(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = fixture(
            cx,
            serde_json::json!({
                "segments": [{ "id": "segment-0", "start": 2.0, "end": 4.0, "text": "spoken",
                    "words": [{ "text": "spoken", "start": 2.0, "end": 4.0 }] }],
                "settings": { "enabled": false },
                "sourceTimed": true
            }),
        );
        editor.update_in(cx, |editor, window, cx| {
            assert!(editor.add_caption_at(
                2.5,
                crate::editor_edits::NEW_CAPTION_LENGTH,
                false,
                window,
                cx
            ));
            assert!(editor.tracks.caption);
            assert!(editor.project.captions.as_ref().unwrap().settings.enabled);
            assert_eq!(
                texts(editor),
                [
                    ("spoken".to_string(), 2.0, 4.0),
                    ("New caption".to_string(), 4.0, 6.0)
                ]
            );
            assert!(editor.add_caption_at(9.5, 1.0, true, window, cx));
            assert_eq!(texts(editor)[2], ("New caption".to_string(), 9.0, 10.0));
            let doc =
                crate::transcript::model::flatten_words(editor.project.captions.as_ref().unwrap());
            assert_eq!(doc.len(), 1);
        });
    }

    #[gpui::test]
    fn a_full_caption_track_refuses_with_a_notice(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = fixture(
            cx,
            serde_json::json!({
                "segments": [{ "id": "caption-full", "start": 0.0, "end": 10.0, "text": "all" }],
                "settings": { "enabled": true },
                "sourceTimed": true
            }),
        );
        editor.update_in(cx, |editor, window, cx| {
            let before = serde_json::to_value(&editor.project).unwrap();
            assert!(!editor.add_caption_at(5.0, 2.0, false, window, cx));
            assert_eq!(serde_json::to_value(&editor.project).unwrap(), before);
            assert!(editor.notice.is_some());
        });
    }
}

/// The Add Track button: the timeline's one filled action, white on the
/// accent fill (5.5:1) in both themes, deepening on hover so the label keeps
/// its contrast.
fn add_track_paint(this: gpui::Stateful<gpui::Div>, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    let editor = theme.editor;
    let hover = Hsla::from(crate::theme::mix(
        editor.accent_fill,
        gpui::rgb(0x000000),
        0.08,
    ));
    this.bg(Hsla::from(editor.accent_fill))
        .text_color(gpui::white())
        .shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0., 0., 1., 0.22),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        }])
        .hover(move |style| style.bg(hover))
}
