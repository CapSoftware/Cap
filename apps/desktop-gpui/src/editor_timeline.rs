//! The editor timeline -- `routes/editor/Timeline/` at 1:1, read-only.
//!
//! E1 drew two locked tracks and a playhead; E2 made the playhead live. This
//! unit is the real strip: a **view state** (`transform.zoom` / `.position`
//! with the source's clamps, the wheel and pinch paths, `Cmd+=` / `Cmd+-`, the
//! transport's zoom buttons and slider), a **ruler** at its real resolution
//! ladder, **every one of the nine track types** rendered from the project's
//! own `TimelineConfiguration`, the **minimap**, the **edge fade**, and the
//! **hover ghost playhead** that follows `previewTime`.
//!
//! Everything that *mutates* the project -- drag, trim, split, selection,
//! create-by-drag, delete -- lives in [`crate::editor_edits`] and the window's
//! pointer handlers. This file draws; it never writes a config. What E4 added
//! here is only what the picture needs: the selected border, the handles'
//! hover reveal and the split-mode cursor, all through [`SegmentUi`].
//!
//! Three things about this file are worth knowing before reading it:
//!
//! * **Two time domains.** Clip segments live in gapless *recording-flow* time
//!   and every other track lives in *output* time. A fullscreen text segment
//!   pauses the recording clock, so the clip track converts on render
//!   ([`clip_rows`], `TL/ClipTrack.tsx:636-655`) using the hold windows Rust
//!   already computes (`TimelineConfiguration::hold_windows`).
//! * **`timelineBounds` is the clip track's own box, not the container's.**
//!   `<ClipTrack ref={setTimelineRef}>` (`TL/index.tsx:1336`) measures the row
//!   *inside* the scroll body, which carries `pr-1`
//!   (`TL/index.tsx:1326`). Every `secsPerPixel` in the timeline divides by
//!   that width, so it is four pixels narrower than the header strip the
//!   ruler draws into. [`content_width`] carries the 4; E2's version did not.
//! * **The label anchors to the *visible* slice of a segment, not its centre.**
//!   A segment wider than the viewport has its true centre off screen, so
//!   [`visible_box`] clamps it (`useSegmentVisibleBox`, `TL/Track.tsx:147-181`).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use cap_rendering::keycaps::{self, KeycapStyle};

mod playback_follow;

pub use playback_follow::PlaybackFollow;

use cap_project::{
    CaptionTrackSegment, MaskKind, OverlayTrack, OverlayTrackKind, ProjectConfiguration, SceneMode,
    ShapeKind, TextLayout, TimelineConfiguration, ZoomMode,
};
use gpui::{
    AnyElement, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels,
    SharedString, Styled, div, prelude::FluentBuilder, px, svg,
};

use crate::{
    editor_edits::{Selection, TrackSegmentOps, clip_is_muted},
    i18n::tr,
    theme::Theme,
};

// ---------------------------------------------------------------------------
// Layout constants (`TL/index.tsx:62-68`)
// ---------------------------------------------------------------------------

/// The hairline the root shell's timeline card draws, and the padding the
/// timeline lays out inside it: the brief's `10px 12px 12px` less that
/// hairline, which every geometry helper below counts as part of the inset.
pub const TIMELINE_CARD_BORDER: f32 = 1.;
pub const TIMELINE_PADDING: f32 = 11.;
pub const TIMELINE_TOP_PADDING: f32 = 9.;
pub const TIMELINE_BOTTOM_PADDING: f32 = 11.;
pub const TRACK_GUTTER_GAP: f32 = 8.;
pub const TRACK_GUTTER: f32 = 136.;
pub const TRACK_ICON_WIDTH: f32 = TRACK_GUTTER - TRACK_GUTTER_GAP;
pub const TIMELINE_HEADER_HEIGHT: f32 = 26.;
/// The playhead hangs from the ruler's baseline, which is the header's bottom
/// edge measured from the card's padding box.
pub const PLAYHEAD_TOP_OFFSET: f32 = TIMELINE_TOP_PADDING + TIMELINE_HEADER_HEIGHT;
/// The snap-to-zero zone at the timeline's origin (`TL/index.tsx:68, 826`).
pub const START_SNAP_PX: f64 = 10.;

/// `px-2` on the timeline slot (`Editor.tsx:781`) -- the card's own left edge
/// in window coordinates.
pub const TIMELINE_SLOT_PADDING: f32 = 8.;
/// `pr-1` on the scroll body (`TL/index.tsx:1326`). The clip track -- which is
/// what `timelineBounds` measures -- sits inside it, so every `secsPerPixel` in
/// the timeline is computed over a column four pixels narrower than the ruler's.
pub const SCROLL_BODY_PADDING_RIGHT: f32 = 4.;

pub const TRACK_HEIGHT: f32 = 48.;
pub(crate) const CLIP_GRAB_STRIP_HEIGHT: f32 = 16.;
pub const TRACK_ROW_GAP: f32 = 8.;
/// The radius of the band a row draws across its gutter and lane.
pub const TRACK_BAND_RADIUS: f32 = 8.;
/// The gap between the ruler's baseline and the first track row. It is not the
/// row gap: the ruler's ticks already hang into their own strip.
pub const TIMELINE_HEADER_GAP: f32 = 4.;

/// Everything the card spends before the first track row: its hairline, the
/// padding inside it, the ruler and the gap under the ruler.
pub const TIMELINE_CHROME_HEIGHT: f32 = TIMELINE_CARD_BORDER * 2.
    + TIMELINE_TOP_PADDING
    + TIMELINE_BOTTOM_PADDING
    + TIMELINE_HEADER_HEIGHT
    + TIMELINE_HEADER_GAP;

/// The card height that leaves exactly one row visible -- the floor a resize
/// drag (and the auto height) is allowed to reach.
pub const MIN_HUG_HEIGHT: f32 = TIMELINE_CHROME_HEIGHT + TRACK_HEIGHT;

/// The card height that exactly hugs `rows` visible track rows, [`build_rows`]
/// being what decides how many there are.
pub fn hug_height(rows: usize) -> f32 {
    let rows = rows.max(1) as f32;
    TIMELINE_CHROME_HEIGHT + rows * TRACK_HEIGHT + (rows - 1.) * TRACK_ROW_GAP
}

/// The ruler's ticks hang from the baseline: whole seconds are labelled and
/// long, half seconds are short.
const RULER_MAJOR_TICK: f32 = 8.;
const RULER_MINOR_TICK: f32 = 5.;
/// The gutter cell: a 22px tile at 4px of left padding, then the label.
const TRACK_TILE_SIZE: f32 = 26.;
/// Room kept right of the label for the lane's delete button, which sits
/// 24px in from the gutter's edge, so a label never runs under it.
const TRACK_DELETE_CLEARANCE: f32 = 28.;
const TRACK_TILE_INSET: f32 = 4.;
/// How far a paused hold's well sits in from the clip's edges and its own.
const HOLD_INSET_X: f32 = 3.;
const HOLD_INSET_Y: f32 = 6.;
/// The segment's radius, its left accent bar and the content inset that clears
/// it (`0 10px 0 13px`).
const SEGMENT_RADIUS: f32 = 10.;
const SEGMENT_PADDING_RIGHT: f32 = 10.;
/// The selected 3D shot's pose dots: 6px, 5px inside each edge, so the resize
/// handles still own the outer pixels.
pub const CAMERA3D_POSE_DOT: f32 = 6.;
pub const CAMERA3D_POSE_DOT_INSET: f32 = 5.;
/// The waveform's ceiling inside a row, so it never climbs into the labels.
const WAVEFORM_MAX_HEIGHT: f32 = 18.;

/// `SEGMENT_RENDER_PADDING` (`TL/context.ts:14`) -- seconds of slack either
/// side of the viewport before a segment stops being rendered at all.
const SEGMENT_RENDER_PADDING: f64 = 2.;

/// `MAX_TIMELINE_MARKINGS` (`TL/context.ts:11`).
const MAX_TIMELINE_MARKINGS: f64 = 20.;
/// `TIMELINE_MARKING_RESOLUTIONS` (`TL/context.ts:12`).
const TIMELINE_MARKING_RESOLUTIONS: [f64; 13] = [
    0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0,
];

/// `SEGMENT_LABEL_FULL_PX` / `SEGMENT_LABEL_COMPACT_PX` (`TL/Track.tsx:140-141`),
/// and the glyph tier's own floor (`TL/Track.tsx:214`).
const SEGMENT_LABEL_FULL_PX: f64 = 100.;
const SEGMENT_LABEL_COMPACT_PX: f64 = 48.;
const SEGMENT_LABEL_GLYPH_PX: f64 = 16.;
/// Captions, keyboard and audio override the compact tier (`TL/CaptionsTrack.tsx:269`,
/// `TL/KeyboardTrack.tsx:261`, `TL/AudioTrack.tsx:533`).
const SEGMENT_LABEL_COMPACT_TIGHT_PX: f64 = 24.;

/// `MIN_NEW_SEGMENT_PIXEL_WIDTH` / `MIN_NEW_SEGMENT_SECS_WIDTH`
/// (`TL/ZoomTrack.tsx:36-37`), the zoom track's hover-ghost size -- and, since
/// the ghost is where a click puts a segment, the created segment's size too.
pub const MIN_NEW_SEGMENT_PIXEL_WIDTH: f64 = 80.;
pub const MIN_NEW_SEGMENT_SECS_WIDTH: f64 = 1.;

/// `newSegmentMinDuration()` (`TL/ZoomTrack.tsx:96-100`).
pub fn new_segment_min_duration(secs_per_pixel: f64) -> f64 {
    (MIN_NEW_SEGMENT_PIXEL_WIDTH * secs_per_pixel).max(MIN_NEW_SEGMENT_SECS_WIDTH)
}

/// The minimap's chip floor (`TL/Minimap.tsx:9`), the height of its hit strip
/// and the 4px indicator drawn inside that strip, and the width it is allowed
/// to take in the card's bottom-right corner.
const MINIMAP_MIN_CHIP_WIDTH: f32 = 20.;
pub const MINIMAP_HEIGHT: f32 = 10.;
pub const MINIMAP_BAR_HEIGHT: f32 = 4.;

/// The edge fade (`TL/index.tsx:1103-1106`).

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

pub mod track_color {
    pub const CLIP: u32 = 0x3065c8;
    pub const ZOOM: u32 = 0x6c50de;
    pub const CAPTION: u32 = 0x0a6ea9;
    pub const KEYBOARD: u32 = 0xb44b0b;
    pub const STYLE: u32 = 0xa33fba;
    pub const IMAGE: u32 = 0x945c07;
    pub const TEXT: u32 = 0x0e7768;
    pub const MASK: u32 = 0xc63838;
    pub const SHAPE: u32 = 0x5a6787;
    pub const SCENE: u32 = 0x5e6f12;
    pub const AUDIO: u32 = 0x1b7940;
    pub const THREE_D: u32 = 0xbe3b69;
    pub const MUTED: u32 = 0x5f606a;
}

/// A muted clip keeps the clip lane's shape but drops its hue, so it reads as
/// the row's own disabled state rather than as a different track.
fn muted_clip_color(_theme: &Theme) -> Hsla {
    gpui::rgb(track_color::MUTED).into()
}

/// The `EditorPalette` mixers work in `Rgba`, which is what the `--ed-*`
/// tokens are; every track colour in this file is an `Hsla`.
fn seg_fill(theme: &Theme, color: Hsla) -> Hsla {
    theme.editor.seg_fill(gpui::Rgba::from(color)).into()
}

fn seg_fill_sheen(theme: &Theme, color: Hsla) -> gpui::Background {
    let (top, bottom) = theme.editor.seg_gradient(gpui::Rgba::from(color));
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(top, 0.),
        gpui::linear_color_stop(bottom, 1.),
    )
}

fn seg_gloss() -> Vec<gpui::BoxShadow> {
    vec![
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 1., 0.2),
            offset: gpui::point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 1., 0.1),
            offset: gpui::point(px(0.), px(-10.)),
            blur_radius: px(14.),
            spread_radius: px(-6.),
            inset: true,
        },
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 1., 0.12),
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        },
    ]
}

/// The segment's own colour glowing under it: soft on hover, fuller once
/// selected, so selection reads as lit rather than boxed in. Drawn by
/// [`render_segment_glows`] under every row, so it spreads freely.
fn seg_glow(color: Hsla, dark: bool, selected: bool) -> Vec<gpui::BoxShadow> {
    let alpha = match (dark, selected) {
        (true, true) => 0.42,
        (false, true) => 0.32,
        (true, false) => 0.3,
        (false, false) => 0.22,
    };
    // A tight glow that hugs the segment, then a faint wide one that lights
    // the lane around it.
    vec![
        gpui::BoxShadow {
            color: color.opacity(alpha),
            offset: gpui::point(px(0.), px(2.)),
            blur_radius: px(if selected { 12. } else { 10. }),
            spread_radius: px(if selected { -1. } else { -2. }),
            inset: false,
        },
        gpui::BoxShadow {
            color: color.opacity(alpha * 0.35),
            offset: gpui::point(px(0.), px(3.)),
            blur_radius: px(22.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

fn seg_border(theme: &Theme, color: Hsla, extra_alpha: f32) -> Hsla {
    let border = theme.editor.seg_border(gpui::Rgba::from(color));
    Hsla::from(crate::theme::rgba_alpha(
        border,
        (border.a + extra_alpha).clamp(0., 1.),
    ))
}

fn seg_label(theme: &Theme, color: Hsla) -> Hsla {
    theme.editor.seg_label(gpui::Rgba::from(color)).into()
}

fn seg_muted(theme: &Theme, color: Hsla) -> Hsla {
    theme.editor.seg_muted(gpui::Rgba::from(color)).into()
}

fn seg_handle(theme: &Theme, color: Hsla) -> Hsla {
    theme.editor.seg_handle(gpui::Rgba::from(color)).into()
}

pub(crate) fn tile_bg(theme: &Theme, color: Hsla) -> Hsla {
    theme.editor.tile_bg(gpui::Rgba::from(color)).into()
}

pub(crate) fn tile_fg(theme: &Theme, color: Hsla) -> Hsla {
    theme.editor.tile_fg(gpui::Rgba::from(color)).into()
}

fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..color }
}

/// Times read as columns of digits, so every one of them is set in the font's
/// tabular figures.
pub(crate) fn tabular_numerals() -> gpui::FontFeatures {
    gpui::FontFeatures(Arc::new(vec![("tnum".to_string(), 1)]))
}

// ---------------------------------------------------------------------------
// The transform -- `transform.zoom` / `transform.position`
// ---------------------------------------------------------------------------

/// `MAX_ZOOM_IN = 3` seconds visible (`ED/context.ts:184`).
pub const MAX_ZOOM_IN: f64 = 3.;
pub fn zoom_out_limit(total_duration: f64) -> f64 {
    total_duration
}

/// The timeline's viewport: how many seconds are visible, and which second is
/// at the left edge (`ED/context.ts:1453-1487`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    /// Visible seconds.
    pub zoom: f64,
    /// Seconds at the leftmost point.
    pub position: f64,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            zoom: 0.,
            position: 0.,
        }
    }
}

impl Transform {
    /// The initial state: `zoom: zoomOutLimit()`, `position: 0`
    /// (`ED/context.ts:1455, 1474`).
    pub fn initial(total_duration: f64) -> Self {
        Self {
            zoom: zoom_out_limit(total_duration),
            position: 0.,
        }
    }

    pub fn restored(saved: Transform, total_duration: f64) -> Option<Self> {
        if saved.zoom <= 0. {
            return None;
        }
        let mut transform = Self::initial(total_duration);
        transform.update_zoom(saved.zoom, 0., total_duration);
        transform.set_position(saved.position, total_duration);
        Some(transform)
    }

    /// `secsPerPixel = transform.zoom / timelineBounds.width`
    /// (`TL/index.tsx:189`, `TL/context.ts:91-92`).
    /// Floored at the smallest positive double so a transform with no project
    /// behind it yet (`zoom: 0`) divides to zero rather than to `NaN` -- a
    /// `NaN` reaching `px()` poisons the whole layout pass.
    pub fn secs_per_pixel(&self, content_width: f32) -> f64 {
        (self.zoom / (content_width.max(1.) as f64)).max(f64::MIN_POSITIVE)
    }

    /// `setPosition` (`ED/context.ts:1475-1487`): clamped to
    /// `[0, max(zoomOutLimit, totalDuration) + 4 - zoom]`, where `zoom` is
    /// whatever the transform carries *now* -- which is why `update_zoom`
    /// writes the zoom before it calls this.
    pub fn set_position(&mut self, position: f64, total_duration: f64) {
        let upper = zoom_out_limit(total_duration).max(total_duration) + 4. - self.zoom;
        self.position = position.max(0.).min(upper);
    }

    /// `updateZoom(newZoom, origin)` (`ED/context.ts:1389-1403, 1456-1472`):
    /// clamp the zoom into `[MAX_ZOOM_IN, zoomOutLimit]`, then move the
    /// position so `origin` stays at the same fraction across the viewport,
    /// or at its nearest edge when it is outside the viewport.
    ///
    /// The clamp is `Math.max(Math.min(newZoom, zoomOutLimit()), MAX_ZOOM_IN)`
    /// in that order, so on a project shorter than 3 s the *floor* wins and the
    /// viewport is allowed to show more than the whole timeline.
    pub fn update_zoom(&mut self, new_zoom: f64, origin: f64, total_duration: f64) {
        let zoom = new_zoom
            .min(zoom_out_limit(total_duration))
            .max(MAX_ZOOM_IN);

        let visible_origin = origin - self.position;
        let origin_percentage = (visible_origin / self.zoom).clamp(0., 1.);
        let new_visible_origin = zoom * origin_percentage;
        let new_position = origin - new_visible_origin;

        self.zoom = zoom;
        self.set_position(new_position, total_duration);
    }

    /// Logarithmic: on a long recording a linear slider puts every useful
    /// zoom level in its last few pixels.
    pub fn slider_fraction(&self, total_duration: f64) -> f32 {
        let limit = zoom_out_limit(total_duration);
        if limit <= MAX_ZOOM_IN || self.zoom <= 0. {
            return 0.;
        }
        ((limit / self.zoom).ln() / (limit / MAX_ZOOM_IN).ln()).clamp(0., 1.) as f32
    }

    pub fn apply_slider(&mut self, fraction: f32, origin: f64, total_duration: f64) {
        let limit = zoom_out_limit(total_duration);
        let zoom = if limit <= MAX_ZOOM_IN {
            limit
        } else {
            limit * (MAX_ZOOM_IN / limit).powf(f64::from(fraction.clamp(0., 1.)))
        };
        self.update_zoom(zoom, origin, total_duration);
    }

    pub fn fit_all(total_duration: f64) -> Self {
        let mut transform = Self::initial(total_duration);
        transform.set_position(0., total_duration);
        transform
    }

    pub fn fit_range(start: f64, end: f64, total_duration: f64) -> Self {
        let (start, end) = (start.min(end), start.max(end));
        let span = (end - start).max(MAX_ZOOM_IN);
        let mut transform = Self::initial(total_duration);
        transform.update_zoom(span * 1.1, start, total_duration);
        transform.set_position(start - span * 0.05, total_duration);
        transform
    }

    /// The on-mount clamp: a project whose whole duration fits in fewer than
    /// 80 px per second is zoomed in until it does not
    /// (`TL/index.tsx:689-703`). `desiredZoom = timelineBounds.width / 80`.
    pub fn fit_on_mount(&mut self, content_width: f32, total_duration: f64) {
        if content_width <= 0. {
            return;
        }
        // Fast finalization can skip the preparing duration update, leaving
        // the viewport uninitialized even after the project is ready.
        if self.zoom <= 0. {
            *self = Self::initial(total_duration);
        }
        let desired = content_width as f64 / 80.;
        if self.zoom > desired {
            self.update_zoom(desired, 0., total_duration);
        }
    }

    /// `visibleTimeRange` (`TL/context.ts:57-63`).
    fn visible_range(&self) -> (f64, f64) {
        (
            (self.position - SEGMENT_RENDER_PADDING).max(0.),
            self.position + self.zoom + SEGMENT_RENDER_PADDING,
        )
    }

    /// `isSegmentVisible` (`TL/context.ts:65-68`).
    pub(crate) fn segment_visible(&self, start: f64, end: f64) -> bool {
        let (range_start, range_end) = self.visible_range();
        end >= range_start && start <= range_end
    }
}

// ---------------------------------------------------------------------------
// Geometry the window and the transform share
// ---------------------------------------------------------------------------

/// `timelineBounds.width`, which every `secsPerPixel` divides by: the window,
/// less the timeline slot's `px-2`, less the container's own 16px padding on
/// each side, less the scroll body's `pr-1`, less the gutter.
pub fn content_width(viewport_width: f32) -> f32 {
    (viewport_width
        - TIMELINE_SLOT_PADDING * 2.
        - (TIMELINE_CARD_BORDER + TIMELINE_PADDING) * 2.
        - SCROLL_BODY_PADDING_RIGHT
        - TRACK_GUTTER)
        .max(1.)
}

/// The **ruler's** own strip width. `TimelineMarkings` lives in the 32px header
/// (`TL/index.tsx:1220-1226`), which is outside the scroll body, so it is the
/// four pixels of `pr-1` wider than [`content_width`] -- while still being
/// scaled by the clip track's `secsPerPixel`. Ticks therefore line up with the
/// tracks and the strip simply has four pixels of slack at its right edge.
pub fn ruler_width(viewport_width: f32) -> f32 {
    (viewport_width
        - TIMELINE_SLOT_PADDING * 2.
        - (TIMELINE_CARD_BORDER + TIMELINE_PADDING) * 2.
        - TRACK_GUTTER)
        .max(1.)
}

/// The window x of the track content column's left edge --
/// `rect.left + TIMELINE_PADDING + TRACK_GUTTER` in `getTimelineContentMetrics`
/// (`TL/index.tsx:803-816`), where `rect` is the timeline container, itself
/// inset by the slot's `px-2`.
pub fn content_left() -> f32 {
    TIMELINE_SLOT_PADDING + TIMELINE_CARD_BORDER + TIMELINE_PADDING + TRACK_GUTTER
}

/// `timelineTimeFromClientX` (`TL/index.tsx:818-828`), verbatim including the
/// snap-to-zero zone and the clamp to `[0, totalDuration]`.
pub fn time_from_x(x: f32, viewport_width: f32, transform: Transform, total: f64) -> f64 {
    let secs_per_pixel = transform.secs_per_pixel(content_width(viewport_width));
    let raw = secs_per_pixel * (x - content_left()) as f64 + transform.position;
    let snapped = if raw / secs_per_pixel <= START_SNAP_PX {
        0.0
    } else {
        raw
    };
    snapped.clamp(0.0, total.max(0.0))
}

/// The hover time the container's `onMouseMove` publishes as `previewTime`
/// (`TL/index.tsx:1170-1184`). It is **not** `timelineTimeFromClientX`: the
/// pointer outside the content column clears the preview rather than clamping,
/// and there is no upper clamp to `totalDuration` -- only the same
/// snap-to-zero.
pub fn preview_time_from_x(x: f32, viewport_width: f32, transform: Transform) -> Option<f64> {
    let width = content_width(viewport_width);
    let offset_x = (x - content_left()) as f64;
    if offset_x < 0. || offset_x > width as f64 {
        return None;
    }
    let secs_per_pixel = transform.secs_per_pixel(width);
    let hover = transform.position + secs_per_pixel * offset_x;
    Some(if hover / secs_per_pixel <= START_SNAP_PX {
        0.
    } else {
        hover
    })
}

pub fn marking_resolution(zoom: f64) -> f64 {
    for candidate in TIMELINE_MARKING_RESOLUTIONS {
        if zoom / candidate <= MAX_TIMELINE_MARKINGS {
            return candidate;
        }
    }
    TIMELINE_MARKING_RESOLUTIONS[TIMELINE_MARKING_RESOLUTIONS.len() - 1]
}

/// `formatTime` (`routes/editor/utils.ts:1-13`) -- `M:SS`, which is both the
/// transport clock and the **ruler's** label (`TL/index.tsx:48, 1597`). One
/// deliberate deviation: from an hour on it prints `H:MM:SS`, where the source
/// prints a minute count such as `65:05`.
pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    let (hours, minutes, secs) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// The *other* `formatTime`, the clip track's own (`TL/ClipTrack.tsx:129-141`):
/// `Nh Nm Ns` / `Nm Ns` / `Ns`. One deliberate deviation: the source floors,
/// which labels a 0.8s sliver "0s" -- below ten seconds this shows one decimal
/// instead (Blip's `duration_label`).
pub fn format_clip_time(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    let hours = (seconds / 3600.0).floor() as u64;
    let minutes = ((seconds % 3600.0) / 60.0).floor() as u64;
    let secs = (seconds % 60.0).floor() as u64;
    if hours > 0 {
        format!("{hours}h {minutes}m {secs}s")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else if seconds < 9.95 {
        format!("{:.1}s", (seconds * 10.0).round() / 10.0)
    } else {
        format!("{secs}s")
    }
}

/// `useSegmentVisibleBox` (`TL/Track.tsx:147-181`): the pixel box of a
/// segment's intersection with the viewport, in segment-local coordinates,
/// with the centre clamped so a label never leaves the screen.
fn visible_box(start: f64, end: f64, transform: Transform, secs_per_pixel: f64) -> (f64, f64) {
    let segment_width = (end - start) / secs_per_pixel;
    let left_px = (start - transform.position) / secs_per_pixel;
    let viewport_px = transform.zoom / secs_per_pixel;

    let visible_start = (-left_px).max(0.);
    let visible_end = segment_width.min(viewport_px - left_px);
    let visible_width = (visible_end - visible_start).max(0.);

    let margin = 60f64
        .min(segment_width / 2.)
        .min((visible_width / 2.).max(4.));
    let center_x = ((visible_start + visible_end) / 2.)
        .max(margin)
        .min(segment_width - margin);

    (visible_width, center_x)
}

// ---------------------------------------------------------------------------
// Waveform peaks
// ---------------------------------------------------------------------------

pub fn waveform_peaks(blocks: &[&[f32]], channels: u16) -> Vec<f32> {
    cap_gpui_kernels::waveform::peaks(blocks, channels)
}

/// `WAVEFORM_MIN_DB` / `WAVEFORM_SAMPLE_STEP` / `WAVEFORM_MUTE_DB`
/// (`TL/ClipTrack.tsx:49-54`).
const WAVEFORM_MIN_DB: f64 = -60.;
const WAVEFORM_SAMPLE_STEP: f64 = 0.1;
const WAVEFORM_CONTROL_STEP: f64 = 0.05;
const WAVEFORM_PADDING_SECONDS: f64 = 0.3;
const WAVEFORM_MUTE_DB: f64 = -30.;
const MAX_WAVEFORM_SAMPLES: usize = 6000;
/// `SAMPLES_PER_PIXEL` (`TL/ClipTrack.tsx:144`).
const WAVEFORM_SAMPLES_PER_PIXEL: f64 = 2.;

/// `gainToScale` (`TL/ClipTrack.tsx:57-62`): a track muted to -30 dB or below
/// draws nothing, and anything above scales the waveform's height linearly.
pub fn gain_to_scale(gain_db: f64) -> f64 {
    if !gain_db.is_finite() {
        return 1.;
    }
    if gain_db <= WAVEFORM_MUTE_DB {
        return 0.;
    }
    ((gain_db - WAVEFORM_MUTE_DB) / -WAVEFORM_MUTE_DB).max(0.)
}

/// `amplitudeAt` (`TL/ClipTrack.tsx:93-105`): the peak table is indexed at
/// 10 Hz, and a dBFS value becomes a 0..1 height against the -60 dB floor.
fn waveform_amplitude(peaks: &[f32], source_time: Option<f64>) -> f64 {
    let Some(time) = source_time else { return 0. };
    let index = (time * 10.).floor();
    let sample = if index < 0. {
        None
    } else {
        peaks.get(index as usize).copied()
    };
    let db = match sample {
        Some(value) if value.is_finite() => value as f64,
        _ => WAVEFORM_MIN_DB,
    };
    let clamped = db.max(WAVEFORM_MIN_DB);
    (1. + clamped / -WAVEFORM_MIN_DB).clamp(0., 1.)
}

/// `createWaveformPath` (`TL/ClipTrack.tsx:69-127`) in absolute pixels.
///
/// The source builds the path in a 0..1 unit box and lets the 2D context scale
/// it by `(canvasWidth, canvasHeight * scale)` after translating down by
/// `canvasHeight * (1 - scale)` (`:285-290`); gpui has no path transform on
/// `paint_path`, so the same maths is applied to each point as it is emitted.
pub fn waveform_path(geometry: &WaveformGeometry) -> Option<gpui::Path<Pixels>> {
    let &WaveformGeometry {
        ref peaks,
        range,
        target_samples,
        ref holds,
        source_start: segment_start,
        timescale,
        origin,
        size,
        scale,
        clip_bounds,
    } = geometry;
    if peaks.is_empty() || scale <= 0. {
        return None;
    }
    let duration = range.1 - range.0;
    if !duration.is_finite() || duration <= 0. {
        return None;
    }

    let native_samples = (duration * timescale / WAVEFORM_SAMPLE_STEP).ceil() as usize + 1;
    let num_samples = target_samples
        .clamp(50, MAX_WAVEFORM_SAMPLES)
        .min(native_samples);
    if num_samples == 0 {
        return None;
    }
    let time_step = duration / num_samples as f64;

    // `sourceTimeAt` (`TL/ClipTrack.tsx:185-193`): output time back to
    // recording time, or `null` inside a hold -- the mixer renders silence
    // there, so the waveform drops to the baseline.
    let source_time_at = |output_time: f64| -> Option<f64> {
        let mut held = 0.;
        for (start, end) in holds {
            if output_time >= *end {
                held += end - start;
            } else if output_time > *start {
                return None;
            } else {
                break;
            }
        }
        Some(segment_start + (output_time - held) * timescale)
    };

    // Both sample streams below are monotone in time, so when the holds are
    // sorted by start each `source_time_at` evaluation can resume where the
    // previous one stopped instead of rescanning from the first hold. The
    // held sums accumulate in the same order as the rescan, keeping the
    // results bit-identical. Unsorted holds keep the rescan above.
    let holds_sorted = holds.windows(2).all(|window| window[0].0 <= window[1].0);
    let mut cursor_current = (0usize, 0.0);
    let mut cursor_previous = (0usize, 0.0);
    let mut source_time_cursor = |cursor: &mut (usize, f64), output_time: f64| -> Option<f64> {
        while cursor.0 < holds.len() {
            let (start, end) = holds[cursor.0];
            if output_time >= end {
                cursor.1 += end - start;
                cursor.0 += 1;
            } else if output_time > start {
                return None;
            } else {
                break;
            }
        }
        Some(segment_start + (output_time - cursor.1) * timescale)
    };

    let width = f32::from(size.width) as f64;
    let height = f32::from(size.height) as f64;
    let top = f32::from(origin.y) as f64 + height * (1. - scale);
    let left = f32::from(origin.x) as f64;
    let scaled_height = height * scale;
    let clip_left = f32::from(clip_bounds.left()) as f64;
    let clip_right = f32::from(clip_bounds.right()) as f64;
    let clip_bottom = f32::from(clip_bounds.bottom()) as f64;
    let clip_width = clip_right - clip_left;
    let radius = f64::from(SEGMENT_RADIUS)
        .min(clip_width / 2.)
        .min(f32::from(clip_bounds.size.height) as f64 / 2.);
    let bottom_at = |x: f64| clip_bottom - rounded_corner_inset(x - clip_left, clip_width, radius);
    let map = |x: f64, y: f64| {
        let x = (left + x * width).clamp(clip_left, clip_right);
        gpui::point(
            px(x as f32),
            px((top + y * scaled_height).min(bottom_at(x)) as f32),
        )
    };

    let mut builder = gpui::PathBuilder::fill();
    builder.move_to(map(0., 1.));

    let control_step = (WAVEFORM_CONTROL_STEP / timescale / duration).min(0.25);

    for i in 0..=num_samples {
        let time = range.0 + i as f64 * time_step;
        let normalized_x = (time - range.0) / duration;
        let prev_time = time - time_step;
        let prev_x = ((prev_time - range.0) / duration).max(0.);
        let (y, prev_y) = if holds_sorted {
            (
                1. - waveform_amplitude(peaks, source_time_cursor(&mut cursor_current, time)),
                1. - waveform_amplitude(peaks, source_time_cursor(&mut cursor_previous, prev_time)),
            )
        } else {
            (
                1. - waveform_amplitude(peaks, source_time_at(time)),
                1. - waveform_amplitude(peaks, source_time_at(prev_time)),
            )
        };
        let cp_x1 = prev_x + control_step / 2.;
        let cp_x2 = normalized_x - control_step / 2.;
        builder.cubic_bezier_to(map(normalized_x, y), map(cp_x1, prev_y), map(cp_x2, y));
    }

    let closing_x = (range.1 + WAVEFORM_PADDING_SECONDS - range.0) / duration;
    builder.line_to(map(closing_x, 1.));
    let baseline_left = left.max(clip_left);
    let baseline_right = (left + closing_x * width).min(clip_right);
    // GPUI content masks are rectangular. Keep the waveform's curve and
    // baseline inside the clip itself, not the virtualized viewport slice.
    for edge in [clip_right - radius, clip_left] {
        for step in (0..=16).rev() {
            let x = edge + radius * f64::from(step) / 16.;
            if x > baseline_left && x < baseline_right {
                builder.line_to(gpui::point(px(x as f32), px(bottom_at(x) as f32)));
            }
        }
    }
    builder.line_to(gpui::point(
        px(baseline_left as f32),
        px(bottom_at(baseline_left) as f32),
    ));
    builder.close();
    builder.build().ok()
}

/// Everything [`waveform_path`] reads, and the [`WaveformPaths`] key. The peak
/// table is compared by pointer: an entry keeps a strong reference, so the
/// allocation can't be reused while it is cached.
#[derive(Debug, Clone)]
pub struct WaveformGeometry {
    pub peaks: Arc<Vec<f32>>,
    pub range: (f64, f64),
    pub target_samples: usize,
    pub holds: Vec<(f64, f64)>,
    pub source_start: f64,
    pub timescale: f64,
    pub origin: gpui::Point<Pixels>,
    pub size: gpui::Size<Pixels>,
    pub scale: f64,
    pub clip_bounds: gpui::Bounds<Pixels>,
}

impl PartialEq for WaveformGeometry {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.peaks, &other.peaks)
            && self.range == other.range
            && self.target_samples == other.target_samples
            && self.holds == other.holds
            && self.source_start == other.source_start
            && self.timescale == other.timescale
            && self.origin == other.origin
            && self.size == other.size
            && self.scale == other.scale
            && self.clip_bounds == other.clip_bounds
    }
}

/// The span of a segment (segment-local output seconds) its cached waveform
/// path covers. The visible slice is grown to a window anchored on a grid of
/// a quarter of the viewport, so a timeline that scrolls -- playback following
/// the playhead while zoomed in -- reuses one path for a quarter-viewport of
/// travel instead of rebuilding it every frame. A segment that is entirely
/// visible covers exactly that, as before.
pub fn waveform_window(visible: (f64, f64), zoom: f64, duration: f64) -> (f64, f64) {
    if !zoom.is_finite() || zoom <= 0. || !duration.is_finite() || duration <= 0. {
        return visible;
    }
    let grid = zoom / 4.;
    let step = (visible.0 / grid).floor() - 1.;
    let start = (step * grid).max(0.).min(visible.0);
    let end = (start + zoom * 1.5).max(visible.1).min(duration);
    (start, end)
}

/// Where a segment's waveform path sits inside its canvas. Everything is
/// canvas-local, so a timeline that only scrolls keeps hitting the cache; the
/// path is moved into place when painted.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WaveformLayout {
    range: (f64, f64),
    origin: gpui::Point<Pixels>,
    size: gpui::Size<Pixels>,
    samples: usize,
    clip_bounds: gpui::Bounds<Pixels>,
}

/// `view` is the timeline's (position, zoom), `segment` its (start, output
/// duration) and `canvas` the (canvas height, lane width, lane height, wave
/// height). `None` when the segment is off screen.
fn waveform_layout(
    view: (f64, f64),
    segment: (f64, f64),
    full_width: f64,
    canvas: (Pixels, Pixels, Pixels, Pixels),
) -> Option<WaveformLayout> {
    let (view_start, zoom) = view;
    let (timeline_start, output_duration) = segment;
    let (canvas_height, lane_width, lane_height, wave_height) = canvas;
    // The visible slice, in segment-local output seconds
    // (`TL/ClipTrack.tsx:202-245`).
    let view_end = view_start + zoom;
    let visible_start = view_start.max(timeline_start) - timeline_start;
    let visible_end = view_end.min(timeline_start + output_duration) - timeline_start;
    if visible_end <= visible_start {
        return None;
    }
    let px_per_sec = full_width / output_duration;
    let range = waveform_window((visible_start, visible_end), zoom, output_duration);
    let window_width = (range.1 - range.0) * px_per_sec;
    Some(WaveformLayout {
        range,
        origin: gpui::point(px((range.0 * px_per_sec) as f32), px(0.)),
        size: gpui::size(px(window_width as f32), wave_height),
        samples: waveform_window_sample_count(window_width, zoom * px_per_sec),
        clip_bounds: gpui::Bounds {
            origin: gpui::point(px(0.), canvas_height - lane_height),
            size: gpui::size(lane_width, lane_height),
        },
    })
}

/// `waveform_sample_count` for a window wider than the viewport: the sample
/// cap grows with the window, so the slice on screen keeps the density it had
/// when only the visible slice was built.
fn waveform_window_sample_count(window_width: f64, viewport_width: f64) -> usize {
    let scale = if viewport_width.is_finite() && viewport_width > 0. {
        (window_width / viewport_width).max(1.)
    } else {
        1.
    };
    let cap = (MAX_WAVEFORM_SAMPLES as f64 * scale).ceil() as usize;
    ((window_width * WAVEFORM_SAMPLES_PER_PIXEL).ceil() as usize).min(cap)
}

/// `path` moved by `offset`: cached waveform paths are built relative to their
/// segment and placed where the segment is drawn this frame.
fn translated_path(
    mut path: gpui::Path<Pixels>,
    offset: gpui::Point<Pixels>,
) -> gpui::Path<Pixels> {
    for vertex in &mut path.vertices {
        vertex.xy_position = vertex.xy_position + offset;
    }
    path.bounds.origin = path.bounds.origin + offset;
    path
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WaveformTrack {
    Mic,
    System,
    Imported(usize),
}

/// An imported audio file's 10 Hz peak table, built from the samples playback
/// already decoded. `peaks[0]` starts at source frame `source_start`, and the
/// table is good for the 48 kHz frame range `source_start..source_end`, the
/// span that decode covers.
#[derive(Debug, Clone)]
pub struct ImportedWaveform {
    pub peaks: Arc<Vec<f32>>,
    pub source_start: usize,
    pub source_end: usize,
}

impl ImportedWaveform {
    pub fn from_audio(audio: &cap_audio::AudioData) -> Self {
        Self {
            peaks: Arc::new(waveform_peaks(&[audio.samples()], audio.channels())),
            source_start: audio.source_start_sample(),
            source_end: audio.covered_source_end_sample(),
        }
    }

    fn overlapping(windows: &[Self], trim_start: f64, duration: f64) -> &[Self] {
        let frame =
            (trim_start.max(0.) * f64::from(cap_audio::AudioData::SAMPLE_RATE)).round() as usize;
        let index = windows.partition_point(|window| window.source_end <= frame);
        let end = frame.saturating_add(
            (duration * f64::from(cap_audio::AudioData::SAMPLE_RATE)).round() as usize,
        );
        let remaining = &windows[index..];
        &remaining[..remaining.partition_point(|window| window.source_start < end)]
    }

    fn sources(
        windows: &[Self],
        index: usize,
        trim_start: f64,
        duration: f64,
        scale: f64,
    ) -> Vec<WaveformSource> {
        Self::overlapping(windows, trim_start, duration)
            .iter()
            .filter(|waveform| !waveform.peaks.is_empty())
            .map(|waveform| WaveformSource {
                slot: (index, WaveformTrack::Imported(waveform.source_start)),
                peaks: waveform.peaks.clone(),
                scale,
                source_start: waveform.source_origin(trim_start),
                timescale: 1.,
            })
            .collect()
    }

    pub fn covers(&self, (start, end): (usize, usize)) -> bool {
        start >= self.source_start && end <= self.source_end
    }

    /// The [`WaveformGeometry::source_start`] for a segment trimmed to
    /// `trim_start`: the table's own index 0 is `source_start`, not source 0.
    fn source_origin(&self, trim_start: f64) -> f64 {
        trim_start - self.source_start as f64 / f64::from(cap_audio::AudioData::SAMPLE_RATE)
    }
}

/// Shared by every clone of the model, so a drag preview reuses the committed
/// paths and an edit keeps the paths whose slot and geometry it left alone.
#[derive(Default)]
pub struct WaveformPaths(Mutex<WaveformPathsInner>);

#[derive(Default)]
struct WaveformPathsInner {
    entries: HashMap<(usize, WaveformTrack), WaveformEntry>,
    builds: u64,
    hits: u64,
}

struct WaveformEntry {
    geometry: WaveformGeometry,
    path: gpui::Path<Pixels>,
    painted: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct WaveformPathStats {
    pub builds: u64,
    pub hits: u64,
}

impl std::fmt::Debug for WaveformPaths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.try_lock() {
            Ok(inner) => f
                .debug_struct("WaveformPaths")
                .field("entries", &inner.entries.len())
                .field("builds", &inner.builds)
                .field("hits", &inner.hits)
                .finish(),
            Err(_) => f.write_str("WaveformPaths(<locked>)"),
        }
    }
}

impl WaveformPaths {
    fn inner(&self) -> std::sync::MutexGuard<'_, WaveformPathsInner> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn get_or_build(
        &self,
        slot: (usize, WaveformTrack),
        geometry: WaveformGeometry,
    ) -> Option<gpui::Path<Pixels>> {
        let mut inner = self.inner();
        if let Some(entry) = inner.entries.get_mut(&slot)
            && entry.geometry == geometry
        {
            entry.painted = true;
            let path = entry.path.clone();
            inner.hits += 1;
            return Some(path);
        }
        let path = waveform_path(&geometry)?;
        inner.builds += 1;
        inner.entries.insert(
            slot,
            WaveformEntry {
                geometry,
                path: path.clone(),
                painted: true,
            },
        );
        Some(path)
    }

    pub fn sweep(&self) {
        self.inner()
            .entries
            .retain(|_, entry| std::mem::take(&mut entry.painted));
    }

    pub fn stats(&self) -> WaveformPathStats {
        let inner = self.inner();
        WaveformPathStats {
            builds: inner.builds,
            hits: inner.hits,
        }
    }
}

fn rounded_corner_inset(x: f64, width: f64, radius: f64) -> f64 {
    let distance = x.min(width - x).clamp(0., radius);
    if distance >= radius {
        return 0.;
    }
    radius
        - (radius * radius - (radius - distance).powi(2))
            .max(0.)
            .sqrt()
}

/// `numSamples = min(ceil(canvasWidth * SAMPLES_PER_PIXEL), MAX_WAVEFORM_SAMPLES)`
/// (`TL/ClipTrack.tsx:266-269`).
pub fn waveform_sample_count(canvas_width: f64) -> usize {
    ((canvas_width * WAVEFORM_SAMPLES_PER_PIXEL).ceil() as usize).min(MAX_WAVEFORM_SAMPLES)
}

/// A deep shade of the track colour: it sits on the lit bottom of the fill,
/// so a darker shape reads as the sound's outline where a pale one washed
/// the segment out.
pub fn waveform_color(color: Hsla) -> Hsla {
    Hsla {
        l: color.l * 0.5,
        a: 0.6,
        ..color
    }
}

// ---------------------------------------------------------------------------
// The track model
// ---------------------------------------------------------------------------

/// The nine rows, in the source order `TL/index.tsx:1334-1496` mounts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Style,
    Image,
    Clip,
    Caption,
    Keyboard,
    Text,
    Shape,
    Mask,
    Audio,
    Zoom,
    ThreeD,
    Scene,
}

impl TrackKind {
    pub fn can_extend_timeline(self) -> bool {
        matches!(
            self,
            Self::Style | Self::Image | Self::Audio | Self::Text | Self::Shape | Self::Mask
        )
    }

    /// `trackDefinitions` (`TL/index.tsx:89-144`) and `trackIcons` (`:70-80`).
    pub fn label(self) -> &'static str {
        match self {
            // The clip row's gutter label is "Video", not the definition's
            // "Clip" (`TL/index.tsx:1334`).
            Self::Clip => tr::editor::timeline::track::video(),
            Self::Style => tr::editor::timeline::track::style(),
            Self::Image => tr::editor::timeline::track::image(),
            Self::Caption => tr::editor::timeline::track::captions(),
            Self::Keyboard => tr::editor::timeline::track::keyboard(),
            Self::Text => tr::editor::timeline::track::text_track(),
            Self::Shape => tr::editor::timeline::track::shape(),
            Self::Mask => tr::editor::timeline::track::mask(),
            Self::Audio => tr::editor::timeline::track::audio(),
            Self::Zoom => tr::editor::timeline::track::zoom(),
            Self::ThreeD => "3D",
            Self::Scene => tr::editor::timeline::track::scene(),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Clip => "icons/clapperboard.svg",
            Self::Style => "icons/palette.svg",
            Self::Image => "icons/image.svg",
            Self::Caption => "icons/captions.svg",
            Self::Keyboard => "icons/keyboard.svg",
            Self::Text => "icons/type.svg",
            Self::Shape => "icons/shapes.svg",
            Self::Mask => "icons/box-select.svg",
            Self::Audio => "icons/music.svg",
            Self::Zoom => "icons/search.svg",
            Self::ThreeD => "icons/rotate-3d.svg",
            Self::Scene => "icons/video.svg",
        }
    }

    pub fn color(self) -> Hsla {
        gpui::rgb(match self {
            Self::Clip => track_color::CLIP,
            Self::Style => track_color::STYLE,
            Self::Image => track_color::IMAGE,
            Self::Caption => track_color::CAPTION,
            Self::Keyboard => track_color::KEYBOARD,
            Self::Text => track_color::TEXT,
            Self::Shape => track_color::SHAPE,
            Self::Mask => track_color::MASK,
            Self::Audio => track_color::AUDIO,
            Self::Zoom => track_color::ZOOM,
            Self::ThreeD => track_color::THREE_D,
            Self::Scene => track_color::SCENE,
        })
        .into()
    }

    pub fn picker_label(self) -> &'static str {
        match self {
            Self::Clip => tr::editor::timeline::track::clip(),
            other => other.label(),
        }
    }

    pub fn picker_description(self) -> &'static str {
        match self {
            Self::Clip => tr::editor::timeline::picker::clip(),
            Self::Style => tr::editor::timeline::picker::style(),
            Self::Image => tr::editor::timeline::picker::image(),
            Self::Zoom => tr::editor::timeline::picker::zoom(),
            Self::Caption => tr::editor::timeline::picker::caption(),
            Self::Keyboard => tr::editor::timeline::picker::keyboard(),
            Self::Text => tr::editor::timeline::picker::text_overlay(),
            Self::Shape => tr::editor::timeline::picker::shape(),
            Self::Mask => tr::editor::timeline::picker::mask(),
            Self::Audio => tr::editor::timeline::picker::audio(),
            Self::Scene => tr::editor::timeline::picker::scene(),
            Self::ThreeD => tr::editor::timeline::picker::three_d(),
        }
    }

    /// What the add-track hint says over the tile of a single-lane track
    /// that is already on the timeline.
    pub fn picker_remove(self) -> &'static str {
        match self {
            Self::Clip => tr::editor::timeline::remove::clip(),
            Self::Style => tr::editor::timeline::remove::style(),
            Self::Image => tr::editor::timeline::remove::image(),
            Self::Caption => tr::editor::timeline::remove::captions(),
            Self::Keyboard => tr::editor::timeline::remove::keyboard(),
            Self::Text => tr::editor::timeline::remove::text_track(),
            Self::Shape => tr::editor::timeline::remove::shape(),
            Self::Mask => tr::editor::timeline::remove::mask(),
            Self::Audio => tr::editor::timeline::remove::audio(),
            Self::Zoom => tr::editor::timeline::remove::zoom(),
            Self::ThreeD => tr::editor::timeline::remove::three_d(),
            Self::Scene => tr::editor::timeline::remove::scene(),
        }
    }

    pub fn picker_unavailable(self) -> &'static str {
        match self {
            Self::Scene => tr::editor::timeline::picker::scene_unavailable(),
            _ => "",
        }
    }

    pub fn supports_multiple(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Shape | Self::Mask | Self::Audio | Self::Style | Self::Image
        )
    }

    pub fn overlay_track(self, track: u32) -> Option<OverlayTrack> {
        let kind = match self {
            Self::Mask => OverlayTrackKind::Mask,
            Self::Image => OverlayTrackKind::Image,
            Self::Text => OverlayTrackKind::Text,
            Self::Shape => OverlayTrackKind::Shape,
            _ => return None,
        };
        Some(OverlayTrack { kind, track })
    }
}

pub const ADD_TRACK_OPTIONS: &[TrackKind] = &[
    TrackKind::Style,
    TrackKind::Image,
    TrackKind::Caption,
    TrackKind::Keyboard,
    TrackKind::Text,
    TrackKind::Shape,
    TrackKind::Mask,
    TrackKind::Audio,
    TrackKind::Scene,
    TrackKind::ThreeD,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackLanes {
    pub style: u32,
    pub image: u32,
    pub caption: bool,
    pub keyboard: bool,
    pub scene: bool,
    pub three_d: bool,
    pub text: u32,
    pub shape: u32,
    pub mask: u32,
    pub audio: u32,
}

pub(crate) fn scene_available(config: &ProjectConfiguration, has_camera: bool) -> bool {
    (has_camera || config.camera_picture.is_some())
        && (config.requires_camera()
            || config
                .timeline
                .as_ref()
                .is_some_and(|timeline| !timeline.scene_segments.is_empty()))
}

impl TrackLanes {
    pub fn from_project(config: &ProjectConfiguration, has_camera: bool) -> Self {
        let timeline = config.timeline.as_ref();
        Self {
            style: timeline.map_or(0, |timeline| {
                used_config_lane_count(timeline.style_segments.iter().map(|segment| segment.track))
            }),
            image: timeline.map_or(0, |timeline| {
                used_config_lane_count(timeline.image_segments.iter().map(|segment| segment.track))
            }),
            caption: config
                .captions
                .as_ref()
                .map(|captions| captions.settings.enabled)
                .unwrap_or_else(|| {
                    timeline.is_some_and(|timeline| !timeline.caption_segments.is_empty())
                }),
            keyboard: config
                .keyboard
                .as_ref()
                .is_some_and(|keyboard| keyboard.settings.enabled),
            scene: scene_available(config, has_camera),
            three_d: timeline.is_some_and(|timeline| !timeline.camera3d_segments.is_empty()),
            text: timeline.map_or(0, |timeline| {
                used_config_lane_count(timeline.text_segments.iter().map(|segment| segment.track))
            }),
            shape: timeline.map_or(0, |timeline| {
                used_config_lane_count(timeline.shape_segments.iter().map(|segment| segment.track))
            }),
            mask: timeline.map_or(0, |timeline| {
                used_config_lane_count(timeline.mask_segments.iter().map(|segment| segment.track))
            }),
            audio: timeline.map_or(0, |timeline| {
                used_config_lane_count(timeline.audio_segments.iter().map(|segment| segment.track))
            }),
        }
    }

    pub fn is_active(self, kind: TrackKind) -> bool {
        match kind {
            TrackKind::Caption => self.caption,
            TrackKind::Keyboard => self.keyboard,
            TrackKind::Scene => self.scene,
            TrackKind::ThreeD => self.three_d,
            TrackKind::Style => self.style > 0,
            TrackKind::Image => self.image > 0,
            TrackKind::Text => self.text > 0,
            TrackKind::Shape => self.shape > 0,
            TrackKind::Mask => self.mask > 0,
            TrackKind::Audio => self.audio > 0,
            TrackKind::Clip | TrackKind::Zoom => true,
        }
    }

    pub fn count(self, kind: TrackKind) -> u32 {
        match kind {
            TrackKind::Style => self.style,
            TrackKind::Image => self.image,
            TrackKind::Text => self.text,
            TrackKind::Shape => self.shape,
            TrackKind::Mask => self.mask,
            TrackKind::Audio => self.audio,
            _ => 0,
        }
    }
}

fn used_config_lane_count(tracks: impl Iterator<Item = u32>) -> u32 {
    tracks.map(|track| track + 1).max().unwrap_or(0)
}

/// One drawn box on a track. Every field the *read-only* render needs; the
/// per-track extras live in [`SegmentDetail`].
#[derive(Debug, Clone)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    /// Which lane (mask / text / audio are multi-lane, `TL/index.tsx:224-227`).
    pub lane: u32,
    pub detail: SegmentDetail,
}

/// Every string here is a [`SharedString`] and the waveform tables are
/// `Arc`-shared, because the timeline repaints for the playhead at ~100 Hz
/// during playback: a label that allocated on every paint would put a `String`
/// per segment per frame through the allocator for nothing.
#[derive(Debug, Clone)]
pub enum SegmentDetail {
    Style {
        name: SharedString,
        enabled: bool,
    },
    Image {
        name: SharedString,
        enabled: bool,
    },
    /// `TL/ClipTrack.tsx`. `start`/`end` above are the **output-time** box;
    /// these carry the recording-domain numbers the label reads.
    Clip {
        name: SharedString,
        /// `TimelineSegment.start` -- where the clip begins **in the recording
        /// file**. The in-clip ruler hairlines are drawn on this grid
        /// (`TL/ClipTrack.tsx:1437-1438`), not the output one.
        source_start: f64,
        /// `seg.end - seg.start`, which is what the label formats
        /// (`TL/ClipTrack.tsx:1261`) -- the source span, before timescale.
        source_duration: f64,
        timescale: f64,
        muted: bool,
        /// `hideCursor`: the cursor (and its ripples) fade out for this clip.
        cursor_hidden: bool,
        voice_eq: bool,
        volume: f64,
        recording_clip: u32,
        /// Held (paused) windows inside this clip's on-screen box, in output
        /// time (`TL/ClipTrack.tsx:658-666`).
        holds: Arc<[(f64, f64)]>,
        /// The transition into this clip from the one before it: how long
        /// its overlap is on screen, in output seconds (holds inside it
        /// stretch it), and its kind.
        transition_in: Option<(f64, cap_project::ClipTransitionType)>,
    },
    /// `TL/ZoomTrack.tsx:343-349`.
    Zoom {
        amount: f64,
        automatic: bool,
    },
    /// `TL/SceneTrack.tsx:80-102`.
    Scene {
        mode: SceneMode,
    },
    /// A 3D shot, named by the look it is sitting on (`camera3d_shot_label`).
    ThreeD {
        look: &'static str,
    },
    /// `TL/TextTrack.tsx:428-450`.
    Text {
        content: SharedString,
        italic: bool,
        bold: bool,
        fullscreen: bool,
        enabled: bool,
    },
    /// `TL/MaskTrack.tsx:349-350`.
    Mask {
        label: &'static str,
    },
    /// The shape's kind, and its stroke (or fill) colour as a swatch.
    Shape {
        kind: ShapeKind,
        color: Hsla,
        enabled: bool,
    },
    /// `TL/AudioTrack.tsx:449-540`.
    Audio {
        name: SharedString,
        enabled: bool,
        fade_in: f64,
        fade_out: f64,
        path: SharedString,
        trim_start: f64,
        volume_db: f64,
    },
    /// `TL/CaptionsTrack.tsx:176-273`.
    Caption {
        text: SharedString,
    },
    /// `TL/KeyboardTrack.tsx:168-266`.
    Keyboard {
        text: SharedString,
        /// Typed words, which read as text; a shortcut or a lone special key
        /// reads as keys.
        typed: bool,
        /// The keys the overlay draws: what a shortcut shows as small
        /// keycaps.
        keys: Arc<[TimelineKey]>,
    },
}

/// One key a keyboard segment shows on the timeline, and the width its
/// keycap takes, worked out once when the timeline is built so drawing a
/// segment only adds widths.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineKey {
    pub label: SharedString,
    pub modifier: bool,
    pub width: f32,
}

impl TimelineKey {
    fn new(label: SharedString, modifier: bool) -> Self {
        let width = key_chip_width(&label);
        Self {
            label,
            modifier,
            width,
        }
    }
}

impl SegmentDetail {
    fn shows_waveform(&self) -> bool {
        matches!(self, Self::Clip { muted: false, .. })
    }
}

/// A row of the timeline body: a track type plus its lane index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackRow {
    pub kind: TrackKind,
    pub lane: u32,
}

impl TrackRow {
    pub fn from_overlay_track(track: OverlayTrack) -> Self {
        let kind = match track.kind {
            OverlayTrackKind::Mask => TrackKind::Mask,
            OverlayTrackKind::Image => TrackKind::Image,
            OverlayTrackKind::Text => TrackKind::Text,
            OverlayTrackKind::Shape => TrackKind::Shape,
        };
        Self {
            kind,
            lane: track.track,
        }
    }
}

/// Everything the timeline draws, derived once per project-config change.
#[derive(Debug, Clone, Default)]
pub struct TimelineModel {
    pub style: Vec<Segment>,
    pub image: Vec<Segment>,
    pub rows: Vec<TrackRow>,
    pub clips: Vec<Segment>,
    pub zoom: Vec<Segment>,
    pub scene: Vec<Segment>,
    pub three_d: Vec<Segment>,
    pub text: Vec<Segment>,
    pub shape: Vec<Segment>,
    pub mask: Vec<Segment>,
    pub audio: Vec<Segment>,
    pub caption: Vec<Segment>,
    pub keyboard: Vec<Segment>,
    /// Per keyboard press, the start of the later press that clips it on
    /// screen (see [`keyboard_clippers`]); rebuilt with the model and on
    /// keyboard time patches so repaints never re-derive it.
    pub keyboard_clippers: Vec<Option<f64>>,
    /// `clipTimelineOffsets` (`ED/clip-transitions.ts:91-106`) -- where each
    /// clip's box starts in output time, transitions subtracted.
    pub clip_boundaries: Vec<f64>,
    /// `totalDuration()` (`ED/context.ts:1374-1380`).
    pub total_duration: f64,
    /// `gainToScale(project.audio.micVolumeDb)` inputs.
    pub mic_volume_db: f64,
    pub system_volume_db: f64,
    /// One peak table per recording clip, indexed by `recordingSegment`
    /// (`TL/ClipTrack.tsx:713-730`).
    pub mic_waveforms: Vec<Arc<Vec<f32>>>,
    pub system_waveforms: Vec<Arc<Vec<f32>>>,
    /// Imported audio peak tables, keyed by the segment's config `path`.
    pub imported_waveforms: Arc<HashMap<String, Vec<ImportedWaveform>>>,
    pub waveform_paths: Arc<WaveformPaths>,
    /// The span a live ghost trim is removing, in output time. Drawn as a gap
    /// with a red duration badge, the way Blip's ghost resize marks the cut.
    pub clip_ghost_gap: Option<(f64, f64)>,
}

impl TimelineModel {
    /// A blank project's first clip is the canvas everything sits on, so it
    /// is named for that unless the user renamed it.
    pub fn label_blank_canvas(&mut self, timeline: Option<&TimelineConfiguration>) {
        let Some(timeline) = timeline else {
            return;
        };
        for (segment, config) in self.clips.iter_mut().zip(&timeline.segments) {
            let renamed = config
                .name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty());
            if let SegmentDetail::Clip {
                name,
                recording_clip: 0,
                ..
            } = &mut segment.detail
                && !renamed
            {
                *name = SharedString::new_static(tr::editor::timeline::segment::canvas());
            }
        }
    }

    /// Moves one drawn segment to its config's edges after a live drag,
    /// leaving labels, keycaps and lanes as built. Clip boxes depend on
    /// fullscreen text holds, audio carries its trim offset and a 3D shot's
    /// label reads its refitted motion, so those tracks always rebuild, as
    /// does any edit that changed the total or reordered the track.
    pub fn patch_segment_times(
        &mut self,
        timeline: &TimelineConfiguration,
        kind: TrackKind,
        index: usize,
    ) -> bool {
        if timeline.duration() != self.total_duration {
            return false;
        }
        let total = Some(self.total_duration);
        match kind {
            TrackKind::Zoom => patch_times(&mut self.zoom, &timeline.zoom_segments, index, None),
            TrackKind::Scene => patch_times(&mut self.scene, &timeline.scene_segments, index, None),
            TrackKind::Shape => patch_times(&mut self.shape, &timeline.shape_segments, index, None),
            TrackKind::Mask => patch_times(&mut self.mask, &timeline.mask_segments, index, None),
            TrackKind::Style => patch_times(&mut self.style, &timeline.style_segments, index, None),
            TrackKind::Image => patch_times(&mut self.image, &timeline.image_segments, index, None),
            TrackKind::Caption => {
                patch_times(&mut self.caption, &timeline.caption_segments, index, total)
            }
            TrackKind::Keyboard => {
                let patched = patch_times(
                    &mut self.keyboard,
                    &timeline.keyboard_segments,
                    index,
                    total,
                );
                if patched {
                    self.keyboard_clippers = keyboard_clippers(&self.keyboard);
                }
                patched
            }
            TrackKind::Clip | TrackKind::Text | TrackKind::Audio | TrackKind::ThreeD => false,
        }
    }

    pub fn track_height(&self) -> f32 {
        TRACK_HEIGHT
    }

    fn segments_for(&self, row: TrackRow) -> &[Segment] {
        self.segments(row.kind)
    }

    /// The drawn segments of one track, in **config index order** -- which is
    /// what the selection and every mutator in [`crate::editor_edits`] address
    /// them by. Multi-lane tracks keep every lane in one list; the row filters.
    pub fn segments(&self, kind: TrackKind) -> &[Segment] {
        match kind {
            TrackKind::Style => &self.style,
            TrackKind::Image => &self.image,
            TrackKind::Clip => &self.clips,
            TrackKind::Caption => &self.caption,
            TrackKind::Keyboard => &self.keyboard,
            TrackKind::Text => &self.text,
            TrackKind::Shape => &self.shape,
            TrackKind::Mask => &self.mask,
            TrackKind::Audio => &self.audio,
            TrackKind::Zoom => &self.zoom,
            TrackKind::ThreeD => &self.three_d,
            TrackKind::Scene => &self.scene,
        }
    }

    /// The cached clippers for [`Self::keyboard`], recomputed when the cache
    /// does not cover the track (models assembled by hand, e.g. in tests).
    pub fn keyboard_clippers_for(&self) -> std::borrow::Cow<'_, [Option<f64>]> {
        if self.keyboard_clippers.len() == self.keyboard.len() {
            std::borrow::Cow::Borrowed(&self.keyboard_clippers)
        } else {
            std::borrow::Cow::Owned(keyboard_clippers(&self.keyboard))
        }
    }

    /// The drawn end of keyboard press `index` at one zoom level, from the
    /// cached clippers -- O(1), no allocation on the built-model path.
    pub fn keyboard_drawn_end(&self, index: usize, segment: &Segment, secs_per_pixel: f64) -> f64 {
        match self.keyboard_clippers_for().get(index).copied().flatten() {
            Some(clipper_start) => keyboard_clamp_end(segment, clipper_start, secs_per_pixel),
            None => segment.end,
        }
    }

    /// Build the whole model from a project config plus the two facts that do
    /// not live in it: whether the recording has a camera at all
    /// (`meta().hasCamera`, gating the scene row at `TL/index.tsx:200`) and
    /// whether more than one recording clip exists (which decides `"Clip"` vs
    /// `"Clip N"`, `TL/ClipTrack.tsx:617-620`).
    pub fn build(config: &ProjectConfiguration, has_camera: bool, multiple_clips: bool) -> Self {
        Self::build_for(config, has_camera, multiple_clips, None)
    }

    /// [`TimelineModel::build`] for a recording made on `platform`, whose
    /// keyboard the keys print as the renderer draws them.
    pub fn build_for(
        config: &ProjectConfiguration,
        has_camera: bool,
        multiple_clips: bool,
        platform: Option<&cap_project::Platform>,
    ) -> Self {
        let Some(timeline) = config.timeline.as_ref() else {
            return Self::default();
        };

        let holds = timeline.hold_windows();
        let offsets = clip_timeline_offsets(timeline);
        let total_duration = timeline.duration();

        let clips = clip_rows(timeline, &offsets, &holds, multiple_clips);

        let zoom = timeline
            .zoom_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: 0,
                detail: SegmentDetail::Zoom {
                    amount: segment.amount,
                    automatic: matches!(segment.mode, ZoomMode::Auto),
                },
            })
            .collect();

        let scene = timeline
            .scene_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: 0,
                detail: SegmentDetail::Scene { mode: segment.mode },
            })
            .collect();

        let three_d = timeline
            .camera3d_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: 0,
                detail: SegmentDetail::ThreeD {
                    look: crate::editor_panels::camera3d_shot_label(segment),
                },
            })
            .collect();

        let text = timeline
            .text_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: segment.track,
                detail: SegmentDetail::Text {
                    content: if segment.content.is_empty() {
                        SharedString::new_static(tr::editor::timeline::segment::label())
                    } else {
                        SharedString::from(segment.content.clone())
                    },
                    italic: segment.italic,
                    // `font-weight: segment.fontWeight ?? 700` -- gpui has one
                    // weight per family here, so anything at or above 600
                    // draws bold.
                    bold: segment.font_weight >= 600.,
                    fullscreen: matches!(segment.layout, TextLayout::Fullscreen),
                    enabled: segment.enabled,
                },
            })
            .collect();

        let shape = timeline
            .shape_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: segment.track,
                detail: SegmentDetail::Shape {
                    kind: segment.kind,
                    color: shape_swatch(segment),
                    enabled: segment.enabled,
                },
            })
            .collect();

        let mask = timeline
            .mask_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: segment.track,
                detail: SegmentDetail::Mask {
                    label: match segment.mask_type {
                        MaskKind::Sensitive => tr::editor::timeline::segment::sensitive(),
                        MaskKind::Highlight => tr::editor::timeline::segment::highlight(),
                    },
                },
            })
            .collect();

        let audio = timeline
            .audio_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: segment.track,
                detail: SegmentDetail::Audio {
                    name: segment
                        .name
                        .clone()
                        .filter(|name| !name.is_empty())
                        .map_or_else(
                            || SharedString::new_static(tr::editor::timeline::segment::audio()),
                            SharedString::from,
                        ),
                    enabled: segment.enabled,
                    fade_in: segment.fade_in,
                    fade_out: segment.fade_out,
                    path: SharedString::from(segment.path.clone()),
                    trim_start: segment.trim_start,
                    volume_db: f64::from(segment.volume_db),
                },
            })
            .collect();

        // Captions and keyboard clamp their box to `totalDuration`
        // (`TL/CaptionsTrack.tsx:196-199`, `TL/KeyboardTrack.tsx:189-192`).
        let caption = timeline
            .caption_segments
            .iter()
            .map(|segment: &CaptionTrackSegment| Segment {
                start: segment.start,
                end: segment.end.min(total_duration),
                lane: 0,
                detail: SegmentDetail::Caption {
                    text: if segment.text.is_empty() {
                        SharedString::new_static(tr::editor::timeline::segment::caption())
                    } else {
                        SharedString::from(segment.text.clone())
                    },
                },
            })
            .collect();

        // The keys print the way the chosen keyboard prints them; the classic
        // label reads like a Mac's.
        let styled_keys = timeline.keyboard_segments.iter().any(|segment| {
            segment.color_override.is_some() || segment.background_color_override.is_some()
        });
        let key_style = config
            .keyboard
            .as_ref()
            .map(|keyboard| {
                KeycapStyle::from_setting_for(
                    keyboard.settings.effective_style_for(platform, styled_keys),
                    platform,
                )
            })
            .filter(|style| *style != KeycapStyle::Classic)
            .unwrap_or(KeycapStyle::MacOs);
        // As the overlay decides: with typing hidden, a lone key is a key.
        let show_typing = config.keyboard.as_ref().map_or_else(
            || cap_project::KeyboardSettings::default().show_typing,
            |keyboard| keyboard.settings.show_typing,
        );
        let keyboard: Vec<Segment> = timeline
            .keyboard_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end.min(total_duration),
                lane: 0,
                detail: SegmentDetail::Keyboard {
                    text: if segment.display_text.is_empty() {
                        SharedString::new_static("\u{2328}")
                    } else {
                        SharedString::from(segment.display_text.clone())
                    },
                    typed: (show_typing || cap_project::is_manual_keyboard_segment(segment))
                        && is_typed_text(segment),
                    keys: chip_keycaps(segment, key_style)
                        .into_iter()
                        .map(|cap| {
                            // Apple's named keys carry only their word; the
                            // space bar carries nothing and reads as ␣.
                            let label = match (cap.label.is_empty(), cap.legend) {
                                (false, _) => SharedString::from(cap.label),
                                (true, Some(word)) => SharedString::from(word),
                                (true, None) => SharedString::new_static("\u{2423}"),
                            };
                            TimelineKey::new(label, cap.modifier)
                        })
                        .collect(),
                },
            })
            .collect();

        let style = timeline
            .style_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: segment.track,
                detail: SegmentDetail::Style {
                    name: segment.name.clone().into(),
                    enabled: segment.enabled,
                },
            })
            .collect();
        let image = timeline
            .image_segments
            .iter()
            .map(|segment| Segment {
                start: segment.start,
                end: segment.end,
                lane: segment.track,
                detail: SegmentDetail::Image {
                    name: segment.name.clone().into(),
                    enabled: segment.enabled,
                },
            })
            .collect();
        let mut model = Self {
            style,
            image,
            rows: Vec::new(),
            clips,
            zoom,
            scene,
            three_d,
            text,
            shape,
            mask,
            audio,
            caption,
            keyboard_clippers: keyboard_clippers(&keyboard),
            keyboard,
            clip_boundaries: offsets,
            total_duration,
            mic_volume_db: config.audio.mic_volume_db as f64,
            system_volume_db: config.audio.system_volume_db as f64,
            mic_waveforms: Vec::new(),
            system_waveforms: Vec::new(),
            imported_waveforms: Arc::default(),
            waveform_paths: Arc::default(),
            clip_ghost_gap: None,
        };
        model.rows = build_rows(
            config,
            &model,
            has_camera,
            &TrackLanes::from_project(config, has_camera),
        );
        model
    }

    pub fn build_with_lanes(
        config: &ProjectConfiguration,
        has_camera: bool,
        multiple_clips: bool,
        lanes: &TrackLanes,
    ) -> Self {
        Self::build_with_lanes_for(config, has_camera, multiple_clips, lanes, None)
    }

    pub fn build_with_lanes_for(
        config: &ProjectConfiguration,
        has_camera: bool,
        multiple_clips: bool,
        lanes: &TrackLanes,
        platform: Option<&cap_project::Platform>,
    ) -> Self {
        let mut model = Self::build_for(config, has_camera, multiple_clips, platform);
        model.rows = build_rows(config, &model, has_camera, lanes);
        model
    }
}

fn patch_times<T: TrackSegmentOps>(
    drawn: &mut [Segment],
    config: &[T],
    index: usize,
    clamp_end: Option<f64>,
) -> bool {
    if drawn.len() != config.len() {
        return false;
    }
    let end_of = |source: &T| clamp_end.map_or(source.end(), |total| source.end().min(total));
    let key = |source: &T| (source.lane(), source.start(), end_of(source));
    // A reorder only hides behind matching edges when two segments draw the
    // same box, so a tie leaves no way to tell which detail belongs where.
    if config.windows(2).any(|pair| key(&pair[0]) == key(&pair[1])) {
        return false;
    }
    let others_match = drawn
        .iter()
        .zip(config)
        .enumerate()
        .all(|(position, (segment, source))| {
            segment.lane == source.lane()
                && (position == index
                    || (segment.start == source.start() && segment.end == end_of(source)))
        });
    let (Some(segment), Some(source)) = (drawn.get_mut(index), config.get(index)) else {
        return false;
    };
    if !others_match {
        return false;
    }
    segment.start = source.start();
    segment.end = end_of(source);
    true
}

/// Which rows are visible, in source order.
///
/// Initial visibility is derived from the project's own content
/// (`ED/context.ts:1405-1420, 1489-1499`): captions follow their settings flag
/// (falling back to "any caption segment exists"), keyboard follows its
/// settings flag only, 3D appears when the project has any camera3d segment,
/// scene is on by default but gated on `meta().hasCamera && !project.camera.hide`
/// (`TL/index.tsx:200, 238`), and the three multi-lane tracks show one row per
/// used lane (`getUsedTrackCount` / `getTrackRowsWithCount`,
/// `ED/timelineTracks.ts:39-96`).
fn build_rows(
    config: &ProjectConfiguration,
    model: &TimelineModel,
    has_camera: bool,
    lanes: &TrackLanes,
) -> Vec<TrackRow> {
    let mut rows = vec![TrackRow {
        kind: TrackKind::Clip,
        lane: 0,
    }];
    if lanes.caption {
        rows.push(TrackRow {
            kind: TrackKind::Caption,
            lane: 0,
        });
    }
    if lanes.keyboard {
        rows.push(TrackRow {
            kind: TrackKind::Keyboard,
            lane: 0,
        });
    }
    for lane in (0..lane_count(&model.style).max(lanes.style)).rev() {
        rows.push(TrackRow {
            kind: TrackKind::Style,
            lane,
        });
    }
    let mut overlay_tracks = Vec::new();
    for (kind, segments, count) in [
        (TrackKind::Text, &model.text, lanes.text),
        (TrackKind::Shape, &model.shape, lanes.shape),
        (TrackKind::Image, &model.image, lanes.image),
        (TrackKind::Mask, &model.mask, lanes.mask),
    ] {
        overlay_tracks.extend(
            (0..lane_count(segments).max(count))
                .rev()
                .filter_map(|lane| kind.overlay_track(lane)),
        );
    }
    rows.extend(
        config
            .resolved_overlay_order(&overlay_tracks)
            .into_iter()
            .map(TrackRow::from_overlay_track),
    );
    for lane in (0..lane_count(&model.audio).max(lanes.audio)).rev() {
        rows.push(TrackRow {
            kind: TrackKind::Audio,
            lane,
        });
    }
    rows.push(TrackRow {
        kind: TrackKind::Zoom,
        lane: 0,
    });
    if lanes.three_d {
        rows.push(TrackRow {
            kind: TrackKind::ThreeD,
            lane: 0,
        });
    }
    if lanes.scene && scene_available(config, has_camera) {
        rows.push(TrackRow {
            kind: TrackKind::Scene,
            lane: 0,
        });
    }
    rows
}

/// `getUsedTrackCount` (`ED/timelineTracks.ts:39-48`): the highest lane index
/// any segment carries, plus one. Zero when the track has no segments -- the
/// row only exists once something is on it.
fn lane_count(segments: &[Segment]) -> u32 {
    segments
        .iter()
        .map(|segment| segment.lane + 1)
        .max()
        .unwrap_or(0)
}

/// `clipTimelineOffsets` (`ED/clip-transitions.ts:91-106`): each transition
/// subtracts its duration from the running offset, so a crossfade overlaps the
/// two clips it joins. Uses the Rust side's own `effective_transition`
/// (`crates/project/src/configuration.rs:1601`) rather than re-deriving the
/// clamp.
pub fn clip_timeline_offsets(timeline: &TimelineConfiguration) -> Vec<f64> {
    let mut offsets = Vec::with_capacity(timeline.segments.len());
    let mut offset = 0.0;
    for (index, segment) in timeline.segments.iter().enumerate() {
        offset -= timeline
            .effective_transition(index)
            .map_or(0.0, |transition| transition.duration);
        offsets.push(offset);
        offset += segment.duration();
    }
    offsets
}

/// `effectiveToOutput` (`ED/timeline-holds.ts:54-64`) -- a gapless
/// recording-flow timestamp placed back into output time, landing after every
/// hold it passed. Rust's own copy is private
/// (`configuration.rs:1866-1878`), so this is the four-line transcription.
fn effective_to_output(holds: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, end) in holds {
        if output >= *start {
            output += end - start;
        } else {
            break;
        }
    }
    output
}

/// `relativeSegment` (`TL/ClipTrack.tsx:636-666`): a clip's on-screen box is
/// its gapless offset and duration pushed through the hold windows, so the box
/// stretches across every pause a fullscreen text segment inserts inside it.
fn clip_rows(
    timeline: &TimelineConfiguration,
    offsets: &[f64],
    holds: &[(f64, f64)],
    multiple_clips: bool,
) -> Vec<Segment> {
    timeline
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            let previous = offsets.get(index).copied().unwrap_or(0.);
            let start = effective_to_output(holds, previous).max(0.);
            let end = effective_to_output(holds, previous + segment.duration());
            let inner_holds: Arc<[(f64, f64)]> = holds
                .iter()
                .map(|(hold_start, hold_end)| (hold_start.max(start), hold_end.min(end)))
                .filter(|(hold_start, hold_end)| hold_end > hold_start)
                .collect();
            Segment {
                start,
                end,
                lane: 0,
                detail: SegmentDetail::Clip {
                    // A custom name wins over the derived label, as in the
                    // clips sidebar (`displayName`).
                    name: match segment.name.as_deref().map(str::trim) {
                        Some(name) if !name.is_empty() => SharedString::from(name.to_string()),
                        _ if multiple_clips => {
                            SharedString::from(tr::editor::timeline::segment::numbered_clip(
                                segment.recording_clip.saturating_add(1),
                            ))
                        }
                        _ => SharedString::new_static(tr::editor::timeline::segment::clip()),
                    },
                    source_start: segment.start,
                    // The label shows `formatTime(seg.end - seg.start)` -- the
                    // *source* span, not the output one (`TL/ClipTrack.tsx:1261`).
                    source_duration: segment.end - segment.start,
                    timescale: segment.timescale,
                    muted: clip_is_muted(segment) || segment.volume() == 0.0,
                    cursor_hidden: segment.hides_cursor(),
                    voice_eq: segment.active_voice_eq().is_some(),
                    volume: segment.volume(),
                    recording_clip: segment.recording_clip,
                    holds: inner_holds,
                    transition_in: timeline.effective_transition(index).map(|transition| {
                        (
                            effective_to_output(holds, previous + transition.duration) - start,
                            transition.kind,
                        )
                    }),
                },
            }
        })
        .collect()
}

/// `#rrggbb` / `#rgb`, the form every colour in the config takes.
fn parse_hex_color(value: &str) -> Option<Hsla> {
    let hex = value.strip_prefix('#')?;
    let rgb = match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok()?,
        3 => {
            let value = u32::from_str_radix(hex, 16).ok()?;
            let r = (value >> 8) & 0xf;
            let g = (value >> 4) & 0xf;
            let b = value & 0xf;
            (r << 20) | (r << 16) | (g << 12) | (g << 8) | (b << 4) | b
        }
        _ => return None,
    };
    Some(gpui::rgb(rgb).into())
}

/// `getSceneLabel` / `getSceneIcon` (`TL/SceneTrack.tsx:80-102`).
fn scene_label(mode: SceneMode) -> &'static str {
    match mode {
        SceneMode::CameraOnly => tr::editor::timeline::scene::camera_only(),
        SceneMode::HideCamera => tr::editor::timeline::scene::hide_camera(),
        SceneMode::SplitScreen => tr::editor::timeline::scene::split_screen(),
        SceneMode::Floating => tr::editor::timeline::scene::floating(),
        SceneMode::Default => tr::editor::timeline::scene::default(),
    }
}

fn scene_icon(mode: SceneMode) -> &'static str {
    match mode {
        SceneMode::CameraOnly => "icons/video.svg",
        SceneMode::HideCamera => "icons/eye-off.svg",
        SceneMode::SplitScreen => "icons/columns-2.svg",
        SceneMode::Floating => "icons/panel-right.svg",
        SceneMode::Default => "icons/monitor-outline.svg",
    }
}

// ---------------------------------------------------------------------------
// The view state the window owns
// ---------------------------------------------------------------------------

/// Everything about the timeline that is *not* the project: the viewport, the
/// playhead, and the pointer.
#[derive(Debug, Clone, Copy)]
pub struct TimelineView {
    pub transform: Transform,
    /// `editorState.playbackTime`.
    pub playhead: f64,
    /// `editorState.previewTime` -- the hover ghost. `None` while playing or
    /// with the pointer outside the content column (`TL/index.tsx:1170-1188`).
    pub preview_time: Option<f64>,
    /// `editorState.timeline.hoveredTrack` (`ED/context.ts:1500`). Read by the
    /// zoom and 3D tracks to decide whether to draw their new-segment ghost
    /// (`TL/ZoomTrack.tsx:107`, `TL/ThreeDTrack.tsx:135`).
    pub hovered_track: Option<TrackKind>,
    pub playing: bool,
}

impl Default for TimelineView {
    fn default() -> Self {
        Self {
            transform: Transform::default(),
            playhead: 0.,
            preview_time: None,
            hovered_track: None,
            playing: false,
        }
    }
}

/// What E4's interaction layer contributes to the picture: which segments are
/// selected, which one the pointer is over, and whether the scissors toggle is
/// down. Borrowed rather than folded into [`TimelineView`] because a selection
/// is a `Vec` and the view is `Copy` on the playback path.
#[derive(Debug, Clone, Copy, Default)]
pub struct SegmentUi<'a> {
    /// `editorState.timeline.selection`.
    pub selection: Option<&'a Selection>,
    pub group: &'a [Selection],
    /// `editorState.timeline.interactMode === "split"`, which swaps the cursor
    /// and turns a segment press into a cut.
    pub split_mode: bool,
    /// Marker mode, where a press anywhere on the timeline drops a marker:
    /// segments take the same crosshair and hide their trim handles.
    pub marker_mode: bool,
    /// The segment under the pointer, as `(track, lane, index)`. This is the
    /// `group-hover` the handles' `opacity-100` hangs off
    /// (`TL/Track.tsx:250`).
    pub hovered: Option<(TrackKind, u32, usize)>,
    /// `trackState.draggingSegment` (`TL/ZoomTrack.tsx:785`) plus
    /// `creatingSegmentViaDrag` (`:106`): either one hides the create ghost.
    pub dragging: bool,
    /// `editorState.timeline.audioPicker` -- the empty audio lane whose
    /// library panel is open (`TL/AudioTrack.tsx:405`).
    pub audio_picker_lane: Option<u32>,
    pub voiceover: Option<(f64, f64, u32, f32)>,
    /// `isHoveringGenerateZoomButton` (`TL/ZoomTrack.tsx:308-309, 784`).
    pub hovering_generate_zoom: bool,
    pub scene_preview_time: Option<f64>,
    /// The shots a hovered Auto scene pill would lay down, drawn as ghosts so
    /// a count can be judged against the footage before it is committed.
    pub camera3d_preview: &'a [(f64, f64)],
    /// Which end of the selected 3D shot the panel is editing, for the pose
    /// dots on its box.
    pub camera3d_editing_end: bool,
    /// What the empty keyboard lane offers: the recording's keys, the typing
    /// showing shortcuts only hides, or keys typed in by hand.
    pub key_lane_offer: crate::editor_tabs::KeyLaneOffer,
}

impl SegmentUi<'_> {
    fn is_selected(&self, kind: TrackKind, index: usize) -> bool {
        self.selection
            .is_some_and(|selection| selection.contains(kind, index))
            || self
                .group
                .iter()
                .any(|selection| selection.contains(kind, index))
    }

    fn is_hovered(&self, kind: TrackKind, lane: u32, index: usize) -> bool {
        self.hovered == Some((kind, lane, index))
    }

    fn row_selected(&self, model: &TimelineModel, row: TrackRow) -> bool {
        self.selection
            .into_iter()
            .chain(self.group)
            .any(|selection| {
                selection.track == row.kind
                    && selection.indices.iter().any(|&index| {
                        model
                            .segments_for(row)
                            .get(index)
                            .is_some_and(|segment| segment.lane == row.lane)
                    })
            })
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// The gutter cell: a tinted 22px tile carrying the track's glyph, then the
/// track's name. The saturated pill the source draws
/// (`TL/TrackManager.tsx:264-281`) is gone.
pub fn track_chip(theme: &Theme, kind: TrackKind) -> impl IntoElement {
    div()
        .w_full()
        .h_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .pl(px(TRACK_TILE_INSET))
        .pr(px(TRACK_DELETE_CLEARANCE))
        .child(track_tile(theme, kind))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .line_height(px(16.))
                .child(kind.label()),
        )
}

/// The track's tile: a small piece of its own segment, the same gradient,
/// lit edge and ring, with a white glyph.
pub fn track_tile(theme: &Theme, kind: TrackKind) -> gpui::Div {
    div()
        .flex_none()
        .size(px(TRACK_TILE_SIZE))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .bg(seg_fill_sheen(theme, kind.color()))
        .shadow(vec![
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 1., 0.22),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 1., 0.1),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(1.),
                inset: true,
            },
        ])
        .child(
            svg()
                .path(kind.icon())
                .size(px(14.))
                .flex_none()
                .text_color(gpui::hsla(0., 0., 1., 0.95)),
        )
}

/// `TimelineMarkings` (`TL/index.tsx:1554-1606`).
///
fn ruler_labels(transform: Transform, secs_per_pixel: f64, resolution: f64) -> (f64, f64) {
    let width = format_time(transform.position + transform.zoom).len() as f64 * 7.;
    let major = if resolution.fract() == 0. {
        resolution
    } else {
        resolution * 2.
    };
    // The origin is left-aligned, so it needs another half label before the next centre.
    let step = ((width * 1.5 + 4.) * secs_per_pixel / major).ceil().max(1.);
    (width, step * major)
}

/// The tick ladder walks from `position - (position % resolution)`, so the
/// marks are absolute times on the resolution grid rather than offsets from
/// the viewport -- panning slides them, zooming re-resolves them. Labels appear
/// only on whole seconds, and the origin's label is left-anchored so it does
/// not overhang into the icon gutter.
pub fn render_ruler(theme: &Theme, view: TimelineView, viewport_width: f32) -> AnyElement {
    let transform = view.transform;
    let resolution = marking_resolution(transform.zoom);
    let secs_per_pixel = transform.secs_per_pixel(content_width(viewport_width));
    let strip_width = f64::from(ruler_width(viewport_width));
    let (label_width, label_interval) = ruler_labels(transform, secs_per_pixel, resolution);

    let count = (2. + (transform.zoom + 5.) / resolution).ceil().max(0.) as usize;
    let offset = transform.position % resolution;
    let tick = Hsla::from(theme.editor.line_strong);
    let label = Hsla::from(theme.editor.text_3);

    let mut body = div().relative().flex_1().h_full().ml(px(TRACK_GUTTER));

    // The source renders every mark and hides the negative ones with
    // `visibility`, which costs nothing there and would cost an element here.
    for index in 0..count.min(512) {
        let second = transform.position - offset + index as f64 * resolution;
        if second < 0. {
            continue;
        }
        let x = (second - transform.position) / secs_per_pixel;
        if x > strip_width {
            break;
        }
        let major = second % 1. == 0.;
        let label_left = if second == 0. {
            x
        } else {
            x - label_width / 2.
        };
        let show_label = second % label_interval == 0.
            && label_left >= 0.
            && label_left + label_width <= strip_width;
        body = body.child(
            div()
                .absolute()
                .left(px(x as f32))
                .bottom_0()
                .w(px(1.))
                .h(px(if major {
                    RULER_MAJOR_TICK
                } else {
                    RULER_MINOR_TICK
                }))
                .bg(tick)
                .when(show_label, |this| {
                    this.child(
                        div()
                            .absolute()
                            .bottom(px(10.))
                            .left(px((label_left - x) as f32))
                            .w(px(label_width as f32))
                            .flex()
                            .when(second != 0., |this| this.justify_center())
                            .text_size(px(11.))
                            .line_height(px(13.))
                            .font_features(tabular_numerals())
                            .text_color(label)
                            .child(format_time(second)),
                    )
                }),
        );
    }

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_end()
        .child(body)
        .into_any_element()
}

pub fn minimap_bounds(viewport_width: f32) -> (f32, f32) {
    (content_left(), ruler_width(viewport_width))
}

pub fn minimap_chip(transform: Transform, total_duration: f64, bar_width: f32) -> (f32, f32) {
    let total = total_duration.max(0.001);
    let bar_width = bar_width.max(1.);
    let chip_width = ((transform.zoom * bar_width as f64 / total) as f32)
        .clamp(MINIMAP_MIN_CHIP_WIDTH.min(bar_width), bar_width);
    let max_position = (total - transform.zoom).max(0.001);
    let chip_left = ((transform.position / max_position).clamp(0., 1.) as f32)
        * (bar_width - chip_width).max(0.);
    (chip_left, chip_width)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinimapDragKind {
    Move,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy)]
pub struct MinimapDrag {
    pub kind: MinimapDragKind,
    start_x: f32,
    start: Transform,
    seconds_per_pixel: f64,
    move_scale: f64,
}

impl MinimapDrag {
    pub fn begin(
        x: f32,
        bar_left: f32,
        bar_width: f32,
        total: f64,
        transform: &mut Transform,
    ) -> Option<Self> {
        if !x.is_finite()
            || !bar_left.is_finite()
            || !bar_width.is_finite()
            || !total.is_finite()
            || !transform.zoom.is_finite()
            || !transform.position.is_finite()
            || bar_width <= 0.
            || total - transform.zoom <= 0.01
        {
            return None;
        }
        let (chip_left, chip_width) = minimap_chip(*transform, total, bar_width);
        let offset = x - bar_left;
        let kind = if offset < chip_left || offset > chip_left + chip_width {
            transform.set_position(
                offset as f64 / bar_width as f64 * total - transform.zoom / 2.,
                total,
            );
            MinimapDragKind::Move
        } else if offset < chip_left + 8. {
            MinimapDragKind::Left
        } else if offset > chip_left + chip_width - 8. {
            MinimapDragKind::Right
        } else {
            MinimapDragKind::Move
        };
        Some(Self {
            kind,
            start_x: x,
            start: *transform,
            seconds_per_pixel: total / bar_width as f64,
            move_scale: (total - transform.zoom) / (bar_width - chip_width).max(1.) as f64,
        })
    }

    pub fn update(self, x: f32, total: f64) -> Transform {
        let mut transform = self.start;
        if !x.is_finite() {
            return transform;
        }
        let delta = (x - self.start_x) as f64;
        match self.kind {
            MinimapDragKind::Move => {
                transform.set_position(self.start.position + delta * self.move_scale, total);
            }
            MinimapDragKind::Left => transform.update_zoom(
                self.start.zoom - delta * self.seconds_per_pixel,
                self.start.position + self.start.zoom,
                total,
            ),
            MinimapDragKind::Right => transform.update_zoom(
                self.start.zoom + delta * self.seconds_per_pixel,
                self.start.position,
                total,
            ),
        }
        transform
    }
}

pub fn render_minimap(
    theme: &Theme,
    model: &TimelineModel,
    view: TimelineView,
    bar_width: f32,
    duration: f64,
) -> AnyElement {
    let total = duration.max(0.001);
    let bar_width = bar_width.max(1.);
    let zoomed_in = total - view.transform.zoom > 0.01;
    let (chip_left, chip_width) = minimap_chip(view.transform, total, bar_width);

    let mut bar = div()
        .relative()
        .w_full()
        .h(px(MINIMAP_BAR_HEIGHT))
        .overflow_hidden()
        .rounded(px(2.))
        .bg(Hsla::from(theme.editor.ctl_active))
        .when(!zoomed_in, |this| this.opacity(0.));

    for offset in &model.clip_boundaries {
        if *offset <= 0. || *offset >= total {
            continue;
        }
        bar = bar.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(gpui::relative((offset / total) as f32))
                .w(px(1.))
                .bg(with_alpha(TrackKind::Clip.color(), 0.5)),
        );
    }

    div()
        .w_full()
        .h_full()
        .flex()
        .items_center()
        .child(
            bar.child(
                div()
                    .id("timeline-minimap-chip")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(chip_left))
                    .w(px(chip_width))
                    .rounded(px(2.))
                    .bg(with_alpha(Hsla::from(theme.editor.text_3), 0.5))
                    .cursor(gpui::CursorStyle::OpenHand)
                    .hover(|style| style.bg(with_alpha(Hsla::from(theme.editor.text_3), 0.75)))
                    .children([true, false].map(|left| {
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .w(px(8.))
                            .when(left, |handle| handle.left_0())
                            .when(!left, |handle| handle.right_0())
                            .cursor(gpui::CursorStyle::ResizeLeftRight)
                    })),
            ),
        )
        .into_any_element()
}

/// One track row, drawn as a single band across the gutter and the lane so a
/// label always reads as belonging to the strip beside it: the gutter cell in
/// the band's leading [`TRACK_GUTTER`] pixels, then a `flex-1 relative
/// overflow-hidden min-w-0` content cell (`TL/index.tsx:1516-1550`).
pub fn render_row(
    theme: &Theme,
    model: &TimelineModel,
    row: TrackRow,
    view: TimelineView,
    viewport_width: f32,
    ui: SegmentUi<'_>,
) -> AnyElement {
    let height = model.track_height();
    let selected = ui.row_selected(model, row);
    let active_bg = Hsla::from(theme.editor.ctl);
    let active_text = Hsla::from(theme.editor.text_1);
    div()
        .relative()
        .flex()
        .flex_row()
        .items_stretch()
        .h(px(height))
        .flex_none()
        .rounded(px(TRACK_BAND_RADIUS))
        .when(selected, |this| this.bg(active_bg))
        .text_color(if selected {
            active_text
        } else {
            Hsla::from(theme.editor.text_2).blend(Hsla::from(theme.editor.text_1).opacity(0.5))
        })
        .hover(|style| style.bg(active_bg).text_color(active_text))
        .child(
            div()
                .w(px(TRACK_GUTTER))
                .flex_none()
                .relative()
                .child(track_chip(theme, row.kind)),
        )
        .child(
            div()
                .flex_1()
                .relative()
                .overflow_hidden()
                .min_w_0()
                .rounded_r(px(TRACK_BAND_RADIUS))
                .child(render_track_content(
                    theme,
                    model,
                    row,
                    view,
                    viewport_width,
                    height,
                    ui,
                )),
        )
        .into_any_element()
}

/// The glow under every hovered or selected segment, as one layer the lane
/// area draws beneath all of its rows. Lit there rather than on the segment,
/// the glow spreads past its own lane, across the gaps and up over the ruler
/// without a row edge cutting it off, and it never washes over another clip.
/// Positions are in the lane area's space; `scroll_y` is the rows' scroll
/// offset (zero or negative).
pub fn render_segment_glows(
    theme: &Theme,
    model: &TimelineModel,
    view: TimelineView,
    viewport_width: f32,
    ui: SegmentUi<'_>,
    scroll_y: f32,
) -> Vec<AnyElement> {
    if ui.selection.is_none() && ui.group.is_empty() && ui.hovered.is_none() {
        return Vec::new();
    }
    let width = content_width(viewport_width);
    let secs_per_pixel = view.transform.secs_per_pixel(width);
    let height = model.track_height();
    let dark = theme.is_dark();

    // Resolve glow targets directly from their only sources (selection,
    // group, hover) instead of scanning every segment of every row, then
    // sort into the rows-then-index paint order the scan produced.
    let mut targets: Vec<(usize, TrackKind, usize)> = Vec::new();
    let mut add_target = |kind: TrackKind, index: usize| {
        let Some(segment) = model.segments(kind).get(index) else {
            return;
        };
        let Some(row_index) = model
            .rows
            .iter()
            .position(|row| row.kind == kind && row.lane == segment.lane)
        else {
            return;
        };
        targets.push((row_index, kind, index));
    };
    if let Some(selection) = ui.selection {
        for &index in &selection.indices {
            add_target(selection.track, index);
        }
    }
    for selection in ui.group {
        for &index in &selection.indices {
            add_target(selection.track, index);
        }
    }
    if let Some((kind, _lane, index)) = ui.hovered {
        add_target(kind, index);
    }
    targets.sort_by_key(|target| (target.0, target.2));
    targets.dedup_by(|a, b| a.0 == b.0 && a.2 == b.2);

    let mut glows = Vec::new();
    for &(row_index, kind, index) in &targets {
        let row = model.rows[row_index];
        let segment = &model.segments(kind)[index];
        let end = if kind == TrackKind::Keyboard {
            model.keyboard_drawn_end(index, segment, secs_per_pixel)
        } else {
            segment.end
        };
        if !view.transform.segment_visible(segment.start, end) {
            continue;
        }
        let selected = ui.is_selected(kind, index);
        if !selected && !ui.is_hovered(kind, row.lane, index) {
            continue;
        }
        let top = row_index as f32 * (height + TRACK_ROW_GAP) + scroll_y;
        let left = (((segment.start - view.transform.position) / secs_per_pixel) as f32).max(0.);
        let right = (((end - view.transform.position) / secs_per_pixel) as f32).min(width);
        if right <= left {
            continue;
        }
        let color = if matches!(segment.detail, SegmentDetail::Clip { muted: true, .. }) {
            muted_clip_color(theme)
        } else {
            row.kind.color()
        };
        // A disabled segment glows as faintly as it draws.
        let dim = match &segment.detail {
            SegmentDetail::Text { enabled, .. }
            | SegmentDetail::Shape { enabled, .. }
            | SegmentDetail::Style { enabled, .. }
            | SegmentDetail::Image { enabled, .. }
                if !enabled =>
            {
                0.6
            }
            SegmentDetail::Audio { enabled, .. } if !enabled => 0.5,
            _ => 1.,
        };
        glows.push(
            div()
                .absolute()
                .top(px(top))
                .left(px(TRACK_GUTTER + left))
                .w(px(right - left))
                .h(px(height))
                .rounded(px(SEGMENT_RADIUS))
                .shadow(seg_glow(color.opacity(dim), dark, selected))
                .into_any_element(),
        );
    }
    glows
}

/// The content column of one row: its segments, or the track's own empty state.
#[allow(clippy::too_many_arguments)]
fn render_track_content(
    theme: &Theme,
    model: &TimelineModel,
    row: TrackRow,
    view: TimelineView,
    viewport_width: f32,
    height: f32,
    ui: SegmentUi<'_>,
) -> AnyElement {
    let width = content_width(viewport_width);
    let secs_per_pixel = view.transform.secs_per_pixel(width);
    let segments = model.segments_for(row);

    let mut content = div().relative().size_full();

    let recording = ui
        .voiceover
        .filter(|(_, _, lane, _)| row.kind == TrackKind::Audio && *lane == row.lane);
    if recording.is_none()
        && !segments.iter().any(|segment| segment.lane == row.lane)
        && let Some(empty) = render_empty_track(
            theme,
            row.kind,
            view.hovered_track == Some(row.kind),
            row.kind == TrackKind::Audio && ui.audio_picker_lane == Some(row.lane),
            ui.key_lane_offer,
        )
    {
        content = content.child(empty);
    }

    // Enumerated before the lane filter so the index stays the **config**
    // index -- what the selection and every mutator address segments by.
    for (index, segment) in segments
        .iter()
        .enumerate()
        .filter(|(_, segment)| segment.lane == row.lane)
    {
        // `SEGMENT_RENDER_PADDING` culling (`TL/context.ts:14, 57-68`): a
        // segment outside the viewport plus two seconds is never built.
        if !view.transform.segment_visible(segment.start, segment.end) {
            continue;
        }
        // Key presses linger after the key goes up, so one often runs past
        // the next press; the overlay then shows the newer one. Each is drawn
        // only as far as `keyboard_visible_ends` puts it, so the row reads
        // like the video.
        let clipped = if row.kind == TrackKind::Keyboard {
            let end = model.keyboard_drawn_end(index, segment, secs_per_pixel);
            (end != segment.end).then(|| Segment {
                end,
                ..segment.clone()
            })
        } else {
            None
        };
        let segment = clipped.as_ref().unwrap_or(segment);
        content = content.child(render_segment(
            theme,
            model,
            row.kind,
            index,
            segment,
            view,
            secs_per_pixel,
            height,
            ui.is_selected(row.kind, index),
            ui.is_hovered(row.kind, row.lane, index),
            ui.split_mode,
            ui.marker_mode,
            ui.camera3d_editing_end,
        ));
    }

    if let Some((start, end, _, level)) = recording {
        let left = ((start - view.transform.position) / secs_per_pixel).max(0.) as f32;
        let right = ((end - view.transform.position) / secs_per_pixel) as f32;
        let red = Hsla::from(theme.red_9);
        content = content.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(left))
                .w(px((right - left).max(3.)))
                .rounded(px(SEGMENT_RADIUS))
                .border_1()
                .border_color(red)
                .bg(red.opacity(0.18))
                .overflow_hidden()
                .flex()
                .items_center()
                .when(right - left >= 28., |this| {
                    this.child(
                        div()
                            .ml(px(8.))
                            .size(px(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(red),
                    )
                })
                .when(right - left >= 110., |this| {
                    this.child(
                        div()
                            .ml(px(6.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.editor.text_1))
                            .truncate()
                            .child(tr::editor::voiceover::title()),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .w(px(4.))
                        .rounded_full()
                        .h(px((height - 4.) * level.clamp(0.1, 1.)))
                        .bg(red),
                ),
        );
    }

    // The zoom track's create-by-click ghost (`TL/ZoomTrack.tsx:104-166,
    // 788-802`): while the pointer is over the row and not over an existing
    // segment, a `pointer-events-none z-0` box shows where a new segment would
    // land. Pressing it is what creates the segment.
    if row.kind == TrackKind::Zoom
        && !ui.dragging
        && !ui.marker_mode
        && !ui.hovering_generate_zoom
        && view.hovered_track == Some(TrackKind::Zoom)
        && let Some(preview) = view.preview_time
        && let Some(ghost) = new_zoom_segment(model, preview, secs_per_pixel)
    {
        content = content.child(render_gap_ghost(
            theme,
            TrackKind::Zoom,
            ghost,
            view,
            secs_per_pixel,
            height,
        ));
    }

    if row.kind == TrackKind::Scene
        && !ui.dragging
        && view.hovered_track == Some(TrackKind::Scene)
        && let Some(preview) = ui.scene_preview_time
        && let Some(ghost) = new_scene_segment(model, preview)
    {
        content = content.child(render_gap_ghost(
            theme,
            TrackKind::Scene,
            ghost,
            view,
            secs_per_pixel,
            height,
        ));
    }

    // The 3D lane's create ghost: the shot a click would make, following the
    // pointer. Unlike the zoom lane's it is a whole four-second shot, and it
    // carries the name of the move it would land with.
    if row.kind == TrackKind::ThreeD
        && !ui.dragging
        && ui.camera3d_preview.is_empty()
        && !segments.is_empty()
        && view.hovered_track == Some(TrackKind::ThreeD)
        && let Some(preview) = view.preview_time
        && let Some(ghost) = new_camera3d_ghost(model, preview)
    {
        content = content.child(render_camera3d_ghost(
            theme,
            ghost,
            true,
            view,
            secs_per_pixel,
            height,
        ));
    }

    // The Auto scene picker's preview: the whole track as the hovered count
    // would rebuild it.
    if row.kind == TrackKind::ThreeD {
        for range in ui.camera3d_preview {
            content = content.child(render_camera3d_ghost(
                theme,
                *range,
                false,
                view,
                secs_per_pixel,
                height,
            ));
        }
    }

    if row.kind == TrackKind::Clip
        && let Some((gap_start, gap_end)) = model.clip_ghost_gap
    {
        let x = ((gap_start - view.transform.position) / secs_per_pixel) as f32;
        let width = ((gap_end - gap_start) / secs_per_pixel) as f32;
        if width > 0.5 {
            let mut gap = div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(x))
                .w(px(width))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(with_alpha(Hsla::from(gpui::rgb(0xef4444)), 0.12));
            if width >= 26. {
                gap = gap.child(
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .bg(Hsla::from(gpui::rgb(0xdc2626)))
                        .text_size(px(10.))
                        .line_height(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .child(SharedString::from(format!(
                            "{:.1}s",
                            ((gap_end - gap_start).max(0.) * 10.).round() / 10.
                        ))),
                );
            }
            content = content.child(gap);
        }
    }

    content.into_any_element()
}

/// `newSegmentDetails` (`TL/ZoomTrack.tsx:104-166`): where a new zoom segment
/// would go if the pointer were clicked here, or `None` when the pointer is
/// inside an existing segment or the surrounding gap is too small.
pub fn new_zoom_segment(
    model: &TimelineModel,
    preview: f64,
    secs_per_pixel: f64,
) -> Option<(f64, f64)> {
    new_gap_segment(model, TrackKind::Zoom, preview, secs_per_pixel)
}

pub fn new_scene_segment(model: &TimelineModel, preview: f64) -> Option<(f64, f64)> {
    if !preview.is_finite()
        || preview < 0.0
        || !model.total_duration.is_finite()
        || preview >= model.total_duration
        || model
            .scene
            .iter()
            .any(|segment| preview >= segment.start && preview < segment.end)
    {
        return None;
    }
    let end = model
        .scene
        .iter()
        .filter(|segment| segment.start > preview)
        .map(|segment| segment.start)
        .min_by(f64::total_cmp)
        .unwrap_or(model.total_duration)
        .min(model.total_duration)
        .min(preview + 3.0);
    (end - preview >= 0.5).then_some((preview, end))
}

pub fn new_gap_segment(
    model: &TimelineModel,
    kind: TrackKind,
    preview: f64,
    secs_per_pixel: f64,
) -> Option<(f64, f64)> {
    if !preview.is_finite()
        || preview < 0.0
        || !model.total_duration.is_finite()
        || preview >= model.total_duration
    {
        return None;
    }
    let min_duration = new_segment_min_duration(secs_per_pixel);
    let segments = model.segments(kind);

    let next = segments.iter().find(|segment| preview <= segment.start);
    let previous = segments
        .iter()
        .rev()
        .find(|segment| preview >= segment.start);

    let gap_start = previous.map_or(0.0, |segment| segment.end);
    let gap_end = next
        .map_or(model.total_duration, |segment| segment.start)
        .min(model.total_duration);
    if preview < gap_start || gap_end - gap_start < min_duration {
        return None;
    }
    let start = preview.min(gap_end - min_duration);
    Some((start, start + min_duration))
}

/// A track's segments as the row draws them: key presses end where
/// [`keyboard_visible_ends`] puts them; every other track as stored.
/// Hit-testing uses this so a handle is where it is drawn. Indices are
/// unchanged.
pub fn drawn_segments(
    kind: TrackKind,
    segments: &[Segment],
    secs_per_pixel: f64,
) -> std::borrow::Cow<'_, [Segment]> {
    if kind != TrackKind::Keyboard {
        return std::borrow::Cow::Borrowed(segments);
    }
    let ends = keyboard_visible_ends(segments, secs_per_pixel);
    std::borrow::Cow::Owned(
        segments
            .iter()
            .zip(ends)
            .map(|(segment, end)| Segment {
                end: end.unwrap_or(segment.end),
                ..segment.clone()
            })
            .collect(),
    )
}

/// Where each key press stops being the one on screen: just before the next
/// press to start before its own end and outlast it. A later press that ends
/// first hands the screen back, so it ends nothing unless this box would be
/// painted over it. Never shorter than a few pixels, so a burst of presses
/// stays clickable, and never past the press's own end. One sort, so hovering
/// a long track stays cheap.
pub fn keyboard_visible_ends(segments: &[Segment], secs_per_pixel: f64) -> Vec<Option<f64>> {
    keyboard_clippers(segments)
        .into_iter()
        .zip(segments)
        .map(|(clipper, segment)| {
            clipper.map(|clipper_start| keyboard_clamp_end(segment, clipper_start, secs_per_pixel))
        })
        .collect()
}

/// The drawn end of one press given its clipper, at one zoom level: never
/// shorter than a few pixels, never past the press's own end.
fn keyboard_clamp_end(segment: &Segment, clipper_start: f64, secs_per_pixel: f64) -> f64 {
    (clipper_start - 2.0 * secs_per_pixel)
        .max(segment.start + 6.0 * secs_per_pixel)
        .min(segment.end)
}

/// Which later press clips each press on screen, as that press's start.
/// secs-per-pixel independent -- only [`keyboard_clamp_end`] depends on the
/// zoom -- so callers that repaint at a fixed zoom cache this per model.
pub fn keyboard_clippers(segments: &[Segment]) -> Vec<Option<f64>> {
    let mut order: Vec<usize> = (0..segments.len()).collect();
    order.sort_by(|a, b| segments[*a].start.total_cmp(&segments[*b].start));
    let mut clippers = vec![None; segments.len()];
    let mut next = 0;
    for (position, &index) in order.iter().enumerate() {
        let segment = &segments[index];
        next = next.max(position + 1);
        while next < order.len() && segments[order[next]].start <= segment.start {
            next += 1;
        }
        // A later press that ends first is painted over this one only when
        // it also comes later in the track's order; a drag can leave it
        // earlier, and then this box has to make way for it.
        let ending = order[next..]
            .iter()
            .map(|&later| (later, &segments[later]))
            .take_while(|(_, later)| later.start < segment.end)
            .find(|(later_index, later)| later.end >= segment.end || *later_index < index);
        if let Some((_, later)) = ending {
            clippers[index] = Some(later.start);
        }
    }
    clippers
}

/// The 3D lane's create ghost: where a click would put a shot, and what it
/// would be. Pointer-events-none, like the zoom lane's -- the press is the
/// row's own.
pub fn new_camera3d_ghost(model: &TimelineModel, preview: f64) -> Option<(f64, f64)> {
    let existing: Vec<(f64, f64)> = model
        .three_d
        .iter()
        .map(|segment| (segment.start, segment.end))
        .collect();
    // Over a shot there is nothing to add here: the ghost would jump to a gap
    // somewhere else, which reads as a glitch rather than an offer.
    if existing
        .iter()
        .any(|(start, end)| preview >= *start && preview < *end)
    {
        return None;
    }
    crate::editor_panels::place_camera3d_shot(
        &existing,
        preview,
        crate::editor_panels::CAMERA3D_DEFAULT_SHOT_DURATION,
        model.total_duration,
    )
}

/// What the create ghost can say at this width: the whole offer, its name, or
/// nothing but the plus.
fn camera3d_ghost_label(width: f32, duration: f64) -> Option<String> {
    if width >= 208. {
        Some(tr::editor::timeline::add_shot_with_look(
            tr::editor::panel::camera3d::look::glide_across(),
            crate::i18n::decimal(format!("{duration:.1}")),
        ))
    } else if width >= 84. {
        Some(tr::editor::timeline::add_shot().to_string())
    } else {
        None
    }
}

fn render_camera3d_ghost(
    theme: &Theme,
    (start, end): (f64, f64),
    offer: bool,
    view: TimelineView,
    secs_per_pixel: f64,
    height: f32,
) -> AnyElement {
    let color = TrackKind::ThreeD.color();
    let x = ((start - view.transform.position) / secs_per_pixel) as f32;
    let width = ((end - start) / secs_per_pixel) as f32;
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(x))
        .w(px(width))
        .rounded(px(SEGMENT_RADIUS))
        .border_1()
        .border_dashed()
        .border_color(seg_border(theme, color, 0.))
        .bg(seg_fill(theme, color))
        .child(
            div()
                .h(px(height))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .px(px(8.))
                .overflow_hidden()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(seg_label(theme, color))
                .when(offer, |this| {
                    this.child(
                        svg()
                            .path("icons/plus.svg")
                            .size(px(12.))
                            .flex_none()
                            .text_color(seg_label(theme, color)),
                    )
                    .children(
                        camera3d_ghost_label(width, end - start).map(|label| {
                            div().whitespace_nowrap().child(SharedString::from(label))
                        }),
                    )
                }),
        )
        .into_any_element()
}

fn render_gap_ghost(
    theme: &Theme,
    kind: TrackKind,
    (start, end): (f64, f64),
    view: TimelineView,
    secs_per_pixel: f64,
    height: f32,
) -> AnyElement {
    let color = kind.color();
    let x = ((start - view.transform.position) / secs_per_pixel) as f32;
    let width = ((end - start) / secs_per_pixel) as f32;
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(x))
        .w(px(width))
        .child(
            div()
                .relative()
                .h(px(height))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(SEGMENT_RADIUS))
                .overflow_hidden()
                .bg(seg_fill(theme, color))
                .border_1()
                .border_dashed()
                .border_color(seg_border(theme, color, 0.))
                .text_size(px(14.))
                .text_color(seg_label(theme, color))
                .child("+"),
        )
        .into_any_element()
}

/// The in-lane empty prompt: the track's own copy centred on the lane's band
/// and, where a click fills the lane, the action word that does it. The
/// floating pills and buttons the source draws are gone.
fn render_empty_prompt(
    theme: &Theme,
    color: Hsla,
    copy: &'static str,
    action: Option<&'static str>,
    hovered: bool,
    active: bool,
) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .px(px(10.))
        .rounded(px(SEGMENT_RADIUS))
        // While the lane waits on a pick it is lit as the target: a wash of
        // the track colour inside a dashed ring, the copy still in the
        // window's own text colours so it reads on either theme.
        .when(active, |this| {
            let dark = theme.is_dark();
            this.bg(color.opacity(if dark { 0.16 } else { 0.1 }))
                .border_1()
                .border_dashed()
                .border_color(color.opacity(if dark { 0.6 } else { 0.5 }))
        })
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(Hsla::from(if hovered || active {
            theme.editor.text_2
        } else {
            theme.editor.text_3
        }))
        .child(div().min_w_0().truncate().child(copy))
        .children(action.map(|action| {
            div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .child("\u{b7}")
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Hsla::from(if active {
                            theme.editor.text_1
                        } else {
                            theme.editor.text_2
                        }))
                        .child(action),
                )
        }))
        .into_any_element()
}

/// The empty-lane states. The zoom lane's own prompt is interactive and lives
/// on the window's row overlay instead.
fn render_empty_track(
    theme: &Theme,
    kind: TrackKind,
    hovered: bool,
    active: bool,
    key_lane_offer: crate::editor_tabs::KeyLaneOffer,
) -> Option<AnyElement> {
    let (copy, action) = match kind {
        // `TL/CaptionsTrack.tsx:146-160`.
        TrackKind::Caption => (tr::editor::timeline::empty::captions(), None),
        // `TL/KeyboardTrack.tsx:146-153`.
        // A press puts the recording's keys back, shows the typing the
        // Shortcuts setting hides, or adds keys by hand, and the copy says
        // which.
        TrackKind::Keyboard => match key_lane_offer {
            crate::editor_tabs::KeyLaneOffer::Recorded => (
                tr::editor::timeline::empty::keyboard_recorded(),
                Some(tr::editor::timeline::empty::show_keys()),
            ),
            crate::editor_tabs::KeyLaneOffer::Typing => (
                tr::editor::timeline::empty::keyboard_shortcuts(),
                Some(tr::editor::timeline::empty::show_all_keys()),
            ),
            crate::editor_tabs::KeyLaneOffer::AddByHand => (
                tr::editor::timeline::empty::keyboard(),
                Some(tr::editor::timeline::empty::add_key()),
            ),
        },
        // `TL/AudioTrack.tsx:400-427`, `TL/ThreeDTrack.tsx:319-337`, and the
        // scene lane, which had no empty state at all.
        TrackKind::Audio => (
            tr::editor::timeline::empty::audio(),
            Some(tr::editor::timeline::empty::add_audio()),
        ),
        TrackKind::Scene => (
            tr::editor::timeline::empty::scene(),
            Some(tr::editor::timeline::empty::add_scene()),
        ),
        _ => return None,
    };
    Some(render_empty_prompt(
        theme,
        kind.color(),
        copy,
        action,
        hovered,
        active,
    ))
}

fn render_transition_in(theme: &Theme, overlap_width: f32, clip_width: f32) -> AnyElement {
    let accent = Hsla::from(theme.editor.accent);
    let band_width = overlap_width.min(clip_width).max(3.);
    let hatch = gpui::linear_gradient(
        135.,
        gpui::linear_color_stop(accent.opacity(0.18), 0.42),
        gpui::linear_color_stop(accent.opacity(0.55), 0.5),
    );
    div()
        .absolute()
        .top(px(CLIP_GRAB_STRIP_HEIGHT))
        .bottom_0()
        .left_0()
        .w(px(band_width))
        .bg(hatch)
        .border_x_1()
        .border_color(accent.opacity(0.7))
        .into_any_element()
}

/// `SegmentRoot` (`TL/Track.tsx:100-137`): the positioned box, its tinted fill
/// and inset ring, the accent bar flush against its left edge, the label at
/// whatever tier its visible width allows, and the two trim handles.
#[allow(clippy::too_many_arguments)]
fn render_segment(
    theme: &Theme,
    model: &TimelineModel,
    kind: TrackKind,
    index: usize,
    segment: &Segment,
    view: TimelineView,
    secs_per_pixel: f64,
    height: f32,
    selected: bool,
    hovered: bool,
    split_mode: bool,
    marker_mode: bool,
    camera3d_editing_end: bool,
) -> AnyElement {
    let placing = split_mode || marker_mode;
    let color = if matches!(segment.detail, SegmentDetail::Clip { muted: true, .. }) {
        muted_clip_color(theme)
    } else {
        kind.color()
    };
    let x = ((segment.start - view.transform.position) / secs_per_pixel) as f32;
    let width = ((segment.end - segment.start) / secs_per_pixel) as f32;
    let (visible_width, center_x) =
        visible_box(segment.start, segment.end, view.transform, secs_per_pixel);

    // `!segment.enabled && "opacity-60"` (text, `TL/TextTrack.tsx:365`) and
    // `"opacity-50"` (audio, `TL/AudioTrack.tsx:457`).
    let dim = match &segment.detail {
        SegmentDetail::Text { enabled, .. }
        | SegmentDetail::Shape { enabled, .. }
        | SegmentDetail::Style { enabled, .. }
        | SegmentDetail::Image { enabled, .. }
            if !enabled =>
        {
            Some(0.6)
        }
        SegmentDetail::Audio { enabled, .. } if !enabled => Some(0.5),
        _ => None,
    };

    let mut fill = div()
        .relative()
        .h_full()
        .w_full()
        .flex()
        .flex_row()
        .rounded(px(SEGMENT_RADIUS))
        .overflow_hidden()
        .bg(seg_fill_sheen(theme, color))
        .shadow(seg_gloss());

    // The clip track's waveform and its per-second markings, both under the
    // label (`TL/ClipTrack.tsx:943-957`).
    if let SegmentDetail::Clip {
        holds,
        recording_clip,
        ..
    } = &segment.detail
    {
        let holds_relative: Vec<(f64, f64)> = holds
            .iter()
            .map(|(start, end)| (start - segment.start, end - segment.start))
            .collect();
        let markings = render_clip_markings(
            color,
            segment,
            &holds_relative,
            view,
            secs_per_pixel,
            width,
            height,
        );
        if segment.detail.shows_waveform() {
            fill = fill.child(render_waveform(
                model,
                index,
                segment,
                *recording_clip,
                holds_relative.clone(),
                view,
                width,
                height,
                color,
            ));
        }
        fill = fill.child(markings);
        for (hold_start, hold_end) in holds.iter() {
            let hold_x = ((hold_start - segment.start) / secs_per_pixel) as f32;
            let hold_width = ((hold_end - hold_start) / secs_per_pixel) as f32;
            fill = fill.child(render_hold(hold_x, hold_width));
        }
    }

    if let SegmentDetail::Clip {
        transition_in: Some((seconds, _)),
        ..
    } = &segment.detail
    {
        fill = fill.child(render_transition_in(
            theme,
            (*seconds / secs_per_pixel) as f32,
            width,
        ));
    }

    if let SegmentDetail::Audio {
        path,
        trim_start,
        volume_db,
        ..
    } = &segment.detail
    {
        fill = fill.child(render_imported_waveform(
            model,
            index,
            segment,
            (path, *trim_start, *volume_db),
            view,
            width,
            height,
            color,
        ));
    }

    let (label_width, label_center) = match &segment.detail {
        SegmentDetail::Clip { holds, .. } if !holds.is_empty() => {
            let spans: Vec<(f64, f64)> = holds
                .iter()
                .map(|(start, end)| {
                    (
                        (start - segment.start) / secs_per_pixel,
                        (end - segment.start) / secs_per_pixel,
                    )
                })
                .collect();
            label_box_clear_of(visible_width, center_x, &spans)
        }
        _ => (visible_width, center_x),
    };
    fill = fill.child(render_label(
        theme,
        color,
        segment,
        label_width,
        label_center,
        kind,
    ));

    // The audio track's fade envelopes (`FadeControl`,
    // `TL/AudioTrack.tsx:118-201`). The fade *handles* -- dragging the envelope
    // itself -- are their own interaction and are not built; the shade and the
    // curve are the segment's own state and are drawn.
    if let SegmentDetail::Audio {
        fade_in, fade_out, ..
    } = &segment.detail
    {
        let duration = (segment.end - segment.start).max(0.0001);
        for (edge_in, seconds) in [(true, *fade_in), (false, *fade_out)] {
            let fraction = (seconds / duration).clamp(0., 1.);
            if fraction <= 0.001 {
                continue;
            }
            fill = fill.child(render_fade(
                theme,
                color,
                edge_in,
                fraction as f32,
                width,
                height,
            ));
        }
    }

    // The selected 3D shot's two pose dots: the end the panel is editing, and
    // the other one a click away. They sit `CAMERA3D_POSE_DOT_INSET` inside
    // the box so the resize handles keep the edges themselves.
    if selected
        && matches!(segment.detail, SegmentDetail::ThreeD { .. })
        && width >= CAMERA3D_POSE_DOT_INSET * 2. + CAMERA3D_POSE_DOT * 2. + 6.
    {
        for end in [false, true] {
            let mut dot = div()
                .absolute()
                .top(px((height - CAMERA3D_POSE_DOT) / 2.))
                .size(px(CAMERA3D_POSE_DOT))
                .rounded_full();
            dot = if end {
                dot.right(px(CAMERA3D_POSE_DOT_INSET))
            } else {
                dot.left(px(CAMERA3D_POSE_DOT_INSET))
            };
            fill = fill.child(if end == camera3d_editing_end {
                dot.bg(Hsla::from(theme.editor.accent))
            } else {
                dot.border(px(1.5))
                    .border_color(Hsla::from(theme.editor.accent))
            });
        }
    }

    // `SegmentHandle` (`TL/Track.tsx:236-258`): a 20px hit target with a 3px
    // visible bar, half-overhanging each edge. A *compact* handle carries no
    // `group-hover` class over there, so it stays visible with the pointer on
    // it (`TL/Track.tsx:250`).
    // A key press is often a sliver; its handles wait for the pointer, so a
    // run of presses reads as keys rather than a fence of bars.
    let compact = (width as f64) < 40. && kind != TrackKind::Keyboard;
    let handle_opacity = if compact {
        0.55
    } else if hovered {
        0.9
    } else {
        0.
    };

    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(x))
        .w(px(width))
        .rounded(px(SEGMENT_RADIUS))
        .when_some(dim, |this, opacity| this.opacity(opacity))
        // `interactMode === "split" && "timeline-scissors-cursor"`
        // (`TL/Track.tsx:107-108`). That cursor is an inline SVG data-URI;
        // this rev has the standard set only, so a crosshair stands in.
        .when(
            !placing && kind == TrackKind::Clip && model.clips.len() > 1,
            |this| this.cursor(gpui::CursorStyle::OpenHand),
        )
        .when(placing, |this| this.cursor(gpui::CursorStyle::Crosshair))
        .child(fill)
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(SEGMENT_RADIUS))
                .map(|border| {
                    if selected || (split_mode && hovered) {
                        border
                            .border(px(1.5))
                            .border_color(gpui::hsla(0., 0., 1., 0.9))
                    } else {
                        border.border_1().border_color(seg_border(
                            theme,
                            color,
                            if hovered { 0.10 } else { 0. },
                        ))
                    }
                }),
        )
        .when(!placing, |this| {
            let clip_width = (kind == TrackKind::Clip).then_some(width);
            this.child(render_handle(
                theme,
                color,
                true,
                handle_opacity,
                clip_width,
            ))
            .child(render_handle(
                theme,
                color,
                false,
                handle_opacity,
                clip_width,
            ))
        })
        .into_any_element()
}

fn render_handle(
    theme: &Theme,
    color: Hsla,
    start: bool,
    opacity: f32,
    clip_width: Option<f32>,
) -> impl IntoElement {
    let reach = clip_width.map_or(10., |width| {
        crate::editor_edits::clip_handle_reach(f64::from(width)) as f32
    });
    let overhang = if clip_width.is_some() { 0. } else { reach };
    let inset = overhang + (reach - 3.).clamp(0., 5.);
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .cursor(gpui::CursorStyle::ResizeLeftRight)
        .w(px(reach + overhang))
        .map(|this| {
            if start {
                this.left(px(-overhang))
            } else {
                this.right(px(-overhang))
            }
        })
        .flex()
        .items_center()
        .opacity(opacity)
        .child(
            div()
                .absolute()
                .w(px(reach.min(3.)))
                .h(px(16.))
                .rounded(px(2.))
                .bg(seg_handle(theme, color))
                .map(|this| {
                    if start {
                        this.left(px(inset))
                    } else {
                        this.right(px(inset))
                    }
                }),
        )
}

/// `Markings` (`TL/ClipTrack.tsx:1425-1476`): one hairline per ruler tick,
/// drawn *inside* each clip box in recording time and pushed past the holds the
/// stretched box inserts before it. The gradient is a three-stop fade with the
/// mid colour at the centre -- gpui takes two stops, so it is drawn as two
/// stacked halves.
/// Where a clip's ruler hairlines fall, in pixels from its left edge.
fn clip_marking_xs(
    segment_start: f64,
    source_start: f64,
    holds: &[(f64, f64)],
    position: f64,
    zoom: f64,
    secs_per_pixel: f64,
    width: f32,
) -> Vec<f32> {
    let resolution = marking_resolution(zoom);
    // `visibleMin = transform.position - props.prevDuration + props.segment.start`
    // (`TL/ClipTrack.tsx:1437-1439`): `prevDuration` is the box's output start
    // and `segment.start` its recording-domain start, so the grid is walked in
    // recording time and mapped back through the holds below.
    let visible_min = position - segment_start + source_start;
    let visible_max = visible_min + zoom;
    let first = (visible_min / resolution).floor();
    let count = ((visible_max / resolution).ceil() - first).max(0.) as usize;
    let holds_relative = holds;

    let mut xs = Vec::new();
    for index in 0..count.min(512) {
        let marking = (first + index as f64) * resolution;
        let effective = marking - source_start;
        if effective < 0. {
            continue;
        }
        let x = (effective_to_output(&holds_relative, effective) / secs_per_pixel) as f32;
        // The grid spans the whole viewport, but the clip clips everything
        // past its own right edge.
        if x > width {
            break;
        }
        xs.push(x);
    }
    xs
}

fn render_clip_markings(
    color: Hsla,
    segment: &Segment,
    holds: &[(f64, f64)],
    view: TimelineView,
    secs_per_pixel: f64,
    width: f32,
    height: f32,
) -> impl IntoElement {
    let SegmentDetail::Clip { source_start, .. } = segment.detail else {
        return div();
    };
    let via = with_alpha(color, 0.14);
    let transparent = with_alpha(color, 0.);

    let mut root = div();
    for x in clip_marking_xs(
        segment.start,
        source_start,
        holds,
        view.transform.position,
        view.transform.zoom,
        secs_per_pixel,
        width,
    ) {
        let radius = SEGMENT_RADIUS.min(width / 2.).min(height / 2.);
        let inset = rounded_corner_inset(f64::from(x), f64::from(width), f64::from(radius)).max(
            rounded_corner_inset(f64::from(x + 1.), f64::from(width), f64::from(radius)),
        ) as f32;
        let marking_height = (height - 2. * inset).max(0.);
        root = root.child(
            div()
                .absolute()
                .top(px(inset))
                .left(px(x))
                .w(px(1.))
                .h(px(marking_height))
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .h(px(marking_height / 2.))
                        .bg(gpui::linear_gradient(
                            180.,
                            gpui::linear_color_stop(transparent, 0.),
                            gpui::linear_color_stop(via, 1.),
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(marking_height / 2.))
                        .bg(gpui::linear_gradient(
                            180.,
                            gpui::linear_color_stop(via, 0.),
                            gpui::linear_color_stop(transparent, 1.),
                        )),
                ),
        );
    }
    root
}

/// One audio fade envelope (`fadeGeometry` / `fadeEnvelopeCurve` /
/// `FadeControl`, `TL/AudioTrack.tsx:63-201`): the faded span washed back
/// towards the card with the envelope curve along its top, plus the 10px
/// corner triangle at the segment's edge.
///
/// The source draws the curve in a `viewBox="0 0 100 100"` with
/// `preserveAspectRatio="none"`, so the two cubic control points are in
/// percent of the span; they are scaled into pixels here.
fn render_fade(
    theme: &Theme,
    color: Hsla,
    edge_in: bool,
    fraction: f32,
    width: f32,
    height: f32,
) -> impl IntoElement {
    let span = (fraction * width).max(0.);
    let shade_x = if edge_in { 0. } else { width - span };
    let shade = with_alpha(Hsla::from(theme.editor.window), 0.55);
    let curve = with_alpha(seg_label(theme, color), 0.85);
    let corner = with_alpha(seg_handle(theme, color), 0.8);

    div()
        .absolute()
        .inset_0()
        .child(rounded_segment_overlay(shade, shade_x, span, width))
        .child(
            // `M 0,100 C 0,68 span*0.55,10 span,0` in, and
            // `M 100,100 C 100,68 endX + span*0.45,10 endX,0` out. The source
            // draws it in a `viewBox="0 0 100 100"` with
            // `preserveAspectRatio="none"`, so the control points are percent
            // of the span; they are scaled into the element's own bounds here,
            // which is also what puts the path in window coordinates.
            gpui::canvas(
                |bounds, _window, _cx| bounds,
                move |_, bounds, window, _cx| {
                    let mut builder = gpui::PathBuilder::stroke(px(1.5));
                    let point = |x: f32, percent: f32| {
                        let x = x.clamp(0., width);
                        let inset = rounded_corner_inset(
                            f64::from(x),
                            f64::from(width),
                            f64::from(SEGMENT_RADIUS.min(width / 2.).min(height / 2.)),
                        ) as f32;
                        gpui::point(
                            bounds.origin.x + px(x),
                            bounds.origin.y
                                + px((height * percent / 100.).clamp(inset, height - inset)),
                        )
                    };
                    if edge_in {
                        builder.move_to(point(0., 100.));
                        builder.cubic_bezier_to(
                            point(span, 0.),
                            point(0., 68.),
                            point(span * 0.55, 10.),
                        );
                    } else {
                        let end_x = width - span;
                        builder.move_to(point(width, 100.));
                        builder.cubic_bezier_to(
                            point(end_x, 0.),
                            point(width, 68.),
                            point(end_x + span * 0.45, 10.),
                        );
                    }
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, curve);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            // `FadeCornerTriangle`: an 11px right triangle in white at 90 %,
            // clipped to the segment's own rounded corner.
            div()
                .absolute()
                .top_0()
                .map(|this| {
                    if edge_in {
                        this.left_0()
                    } else {
                        this.right_0()
                    }
                })
                .size(px(11.))
                .overflow_hidden()
                .child(
                    gpui::canvas(
                        |bounds, _window, _cx| bounds,
                        move |_, bounds, window, _cx| {
                            let mut builder = gpui::PathBuilder::fill();
                            let offset = if edge_in { 0. } else { width - 11. };
                            let point = |x: f32, y: f32| {
                                let local_x = (offset + x).clamp(0., width);
                                let inset = rounded_corner_inset(
                                    f64::from(local_x),
                                    f64::from(width),
                                    f64::from(SEGMENT_RADIUS.min(width / 2.).min(height / 2.)),
                                ) as f32;
                                gpui::point(
                                    bounds.origin.x + px(local_x - offset),
                                    bounds.origin.y + px(y.clamp(inset, height - inset)),
                                )
                            };
                            if edge_in {
                                builder.move_to(point(0., 0.));
                                builder.line_to(point(11., 0.));
                                builder.line_to(point(0., 11.));
                            } else {
                                builder.move_to(point(11., 0.));
                                builder.line_to(point(0., 0.));
                                builder.line_to(point(11., 11.));
                            }
                            builder.close();
                            if let Ok(path) = builder.build() {
                                window.paint_path(path, corner);
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
}

fn rounded_segment_overlay(
    color: Hsla,
    x: f32,
    width: f32,
    segment_width: f32,
) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(x))
        .w(px(width))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-x))
                .w(px(segment_width))
                .rounded(px(SEGMENT_RADIUS))
                .bg(color),
        )
}

/// The paused window a fullscreen text segment inserts inside a clip
/// (`TL/ClipTrack.tsx:959-1002`): a rounded well cut into the clip, shaded
/// along its top and lit along its lower lip, with a pause glyph and, when it
/// fits, its name.
fn render_hold(x: f32, width: f32) -> impl IntoElement {
    let ink = gpui::hsla(0., 0., 1., 0.9);
    let well = (width - HOLD_INSET_X * 2.).max(0.);
    div()
        .absolute()
        .left(px(x + HOLD_INSET_X))
        .top(px(HOLD_INSET_Y))
        .bottom(px(HOLD_INSET_Y))
        .w(px(well))
        .rounded(px(SEGMENT_RADIUS - HOLD_INSET_X))
        .bg(gpui::hsla(0., 0., 0., 0.26))
        .shadow(vec![
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.3),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: true,
            },
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 1., 0.14),
                offset: gpui::point(px(0.), px(-1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
        ])
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .overflow_hidden()
        .when(well >= 14., |this| {
            this.child(
                svg()
                    .path("icons/pause.svg")
                    .size(px(10.))
                    .flex_none()
                    .text_color(ink),
            )
        })
        .when(well >= 64., |this| {
            this.child(
                div()
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink)
                    .child(tr::editor::timeline::paused()),
            )
        })
}

/// The mic and system-audio waveforms under a clip (`TL/ClipTrack.tsx:146-351`).
///
/// The source draws them into a `<canvas>` sized to the segment, virtualising
/// anything wider than 2000px down to the visible slice; gpui paints paths
/// directly, so the same slice is computed and handed to
/// [`waveform_path`] through a `canvas` element that knows its own bounds.
#[allow(clippy::too_many_arguments)]
fn render_waveform(
    model: &TimelineModel,
    index: usize,
    segment: &Segment,
    recording_clip: u32,
    holds: Vec<(f64, f64)>,
    view: TimelineView,
    width: f32,
    height: f32,
    color: Hsla,
) -> impl IntoElement {
    // `micWaveform()` / `systemAudioWaveform()` (`TL/ClipTrack.tsx:713-730`):
    // a track muted below -30 dB draws nothing at all.
    let mic = (model.mic_volume_db >= WAVEFORM_MUTE_DB)
        .then(|| model.mic_waveforms.get(recording_clip as usize).cloned())
        .flatten()
        .unwrap_or_default();
    let system = (model.system_volume_db >= WAVEFORM_MUTE_DB)
        .then(|| model.system_waveforms.get(recording_clip as usize).cloned())
        .flatten()
        .unwrap_or_default();
    if mic.is_empty() && system.is_empty() {
        return div().into_any_element();
    }

    let SegmentDetail::Clip {
        source_start: segment_start,
        timescale,
        volume,
        ..
    } = segment.detail
    else {
        return div().into_any_element();
    };
    let mic_scale = gain_to_scale(model.mic_volume_db) * volume;
    let system_scale = gain_to_scale(model.system_volume_db) * volume;
    waveform_canvas(
        model,
        segment,
        [
            (WaveformTrack::Mic, mic, mic_scale),
            (WaveformTrack::System, system, system_scale),
        ]
        .into_iter()
        .map(|(track, peaks, scale)| WaveformSource {
            slot: (index, track),
            peaks,
            scale,
            source_start: segment_start,
            timescale,
        })
        .collect(),
        holds,
        view,
        width,
        height,
        color,
    )
}

/// An imported audio segment's waveform. Same painter and path cache as the
/// clip track's, so a timeline that only scrolls or plays reuses the built
/// path; the peak table is the one [`ImportedWaveform`] already derived.
#[allow(clippy::too_many_arguments)]
fn render_imported_waveform(
    model: &TimelineModel,
    index: usize,
    segment: &Segment,
    (path, trim_start, volume_db): (&SharedString, f64, f64),
    view: TimelineView,
    width: f32,
    height: f32,
    color: Hsla,
) -> AnyElement {
    let scale = gain_to_scale(volume_db);
    let Some(windows) = model
        .imported_waveforms
        .get(path.as_ref())
        .filter(|_| scale > 0.)
    else {
        return div().into_any_element();
    };
    let sources = ImportedWaveform::sources(
        windows,
        index,
        trim_start,
        segment.end - segment.start,
        scale,
    );
    if sources.is_empty() {
        return div().into_any_element();
    }
    waveform_canvas(
        model,
        segment,
        sources,
        Vec::new(),
        view,
        width,
        height,
        color,
    )
}

struct WaveformSource {
    slot: (usize, WaveformTrack),
    peaks: Arc<Vec<f32>>,
    scale: f64,
    source_start: f64,
    timescale: f64,
}

#[allow(clippy::too_many_arguments)]
fn waveform_canvas(
    model: &TimelineModel,
    segment: &Segment,
    sources: Vec<WaveformSource>,
    holds: Vec<(f64, f64)>,
    view: TimelineView,
    width: f32,
    height: f32,
    color: Hsla,
) -> AnyElement {
    let timeline_start = segment.start;
    let output_duration = (segment.end - segment.start).max(0.0001);
    let transform = view.transform;
    let full_width = width.max(1.) as f64;
    let wave_height = height.min(WAVEFORM_MAX_HEIGHT);
    let wave_color = waveform_color(color);
    let paths = model.waveform_paths.clone();

    gpui::canvas(
        |bounds, _window, _cx| bounds,
        move |_, bounds, window, _cx| {
            let Some(layout) = waveform_layout(
                (transform.position, transform.zoom),
                (timeline_start, output_duration),
                full_width,
                (bounds.size.height, px(width), px(height), px(wave_height)),
            ) else {
                return;
            };

            for source in &sources {
                if matches!(source.slot.1, WaveformTrack::Imported(_))
                    && (source.source_start + layout.range.1 <= 0.
                        || source.source_start + layout.range.0
                            >= source.peaks.len() as f64 * WAVEFORM_SAMPLE_STEP)
                {
                    continue;
                }
                let geometry = WaveformGeometry {
                    peaks: source.peaks.clone(),
                    range: layout.range,
                    target_samples: layout.samples,
                    holds: holds.clone(),
                    source_start: source.source_start,
                    timescale: source.timescale,
                    origin: layout.origin,
                    size: layout.size,
                    scale: source.scale,
                    clip_bounds: layout.clip_bounds,
                };
                if let Some(path) = paths.get_or_build(source.slot, geometry) {
                    let path = translated_path(path, bounds.origin);
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        window.paint_path(path, wave_color)
                    });
                }
            }
        },
    )
    .absolute()
    .bottom_0()
    .left_0()
    .w(px(width))
    .h(px(wave_height))
    .into_any_element()
}

fn label_box_clear_of(visible_width: f64, center_x: f64, covered: &[(f64, f64)]) -> (f64, f64) {
    let start = center_x - visible_width / 2.;
    let end = center_x + visible_width / 2.;
    let mut covered: Vec<(f64, f64)> = covered
        .iter()
        .map(|&(a, b)| (a.max(start), b.min(end)))
        .filter(|(a, b)| b > a)
        .collect();
    if covered.is_empty() {
        return (visible_width, center_x);
    }
    covered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut runs = Vec::new();
    let mut cursor = start;
    for (a, b) in covered {
        if a > cursor {
            runs.push((cursor, a));
        }
        cursor = cursor.max(b);
    }
    if end > cursor {
        runs.push((cursor, end));
    }
    let pick = runs
        .iter()
        .find(|(a, b)| b - a >= SEGMENT_LABEL_COMPACT_PX)
        .or_else(|| {
            runs.iter()
                .max_by(|x, y| (x.1 - x.0).total_cmp(&(y.1 - y.0)))
        });
    match pick {
        Some(&(a, b)) => (b - a, (a + b) / 2.),
        None => (0., center_x),
    }
}

/// `SegmentLabel` (`TL/Track.tsx:186-220`): full, compact and glyph tiers,
/// anchored to the visible box and left-aligned inside the segment's own
/// `0 10px 0 13px` content padding.
fn render_label(
    theme: &Theme,
    color: Hsla,
    segment: &Segment,
    visible_width: f64,
    center_x: f64,
    kind: TrackKind,
) -> impl IntoElement {
    if let SegmentDetail::Keyboard { text, typed, keys } = &segment.detail {
        return render_key_label(theme, color, text, *typed, keys, visible_width, center_x);
    }
    let compact_at = match kind {
        TrackKind::Caption | TrackKind::Keyboard | TrackKind::Audio => {
            SEGMENT_LABEL_COMPACT_TIGHT_PX
        }
        _ => SEGMENT_LABEL_COMPACT_PX,
    };
    let tier = if visible_width >= SEGMENT_LABEL_FULL_PX {
        LabelTier::Full
    } else if visible_width >= compact_at {
        LabelTier::Compact
    } else if visible_width >= SEGMENT_LABEL_GLYPH_PX {
        LabelTier::Glyph
    } else {
        return div();
    };

    let Some(body) = label_body(theme, color, segment, tier, visible_width) else {
        return div();
    };

    // A narrow box cannot pay for the accent bar's clearance and still show
    // anything, so it falls back to a symmetric inset.
    let (pad_left, pad_right) = if tier == LabelTier::Glyph {
        (4., 4.)
    } else if visible_width >= 60. {
        (SEGMENT_PADDING_RIGHT as f64, SEGMENT_PADDING_RIGHT as f64)
    } else {
        (5., 5.)
    };
    let max_width = (visible_width - pad_left - pad_right).max(0.);
    let left = center_x - visible_width / 2. + pad_left;

    div().child(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left as f32))
            .w(px(max_width as f32))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(body),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LabelTier {
    Full,
    Compact,
    Glyph,
}

fn label_row() -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_w_0()
        .max_w_full()
}

fn label_primary(theme: &Theme, color: Hsla) -> gpui::Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(12.))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(seg_label(theme, color))
}

fn label_secondary(theme: &Theme, color: Hsla) -> gpui::Div {
    div()
        .flex_none()
        .text_size(px(11.))
        .line_height(px(15.))
        .font_features(tabular_numerals())
        .text_color(seg_muted(theme, color))
}

/// One key on a keyboard segment: a small physical key in a deeper shade
/// of the segment, lit along its top and standing on a darker lip, with its
/// legend in white. It is exactly as wide as [`key_chip_width`] says, so the
/// keys laid out by [`fit_key_label`] never overrun the segment. Modifiers
/// sit a step quieter than the key they modify.
fn key_chip(theme: &Theme, color: Hsla, key: &TimelineKey) -> gpui::Div {
    let face = theme.editor.badge_fill(gpui::Rgba::from(color));
    div()
        .flex_none()
        .w(px(key.width))
        .h(px(KEY_CHIP_HEIGHT))
        .px(px(KEY_CHIP_PAD_X))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.5))
        .bg(Hsla::from(face))
        .shadow(vec![
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 1., 0.16),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.3),
                offset: gpui::point(px(0.), px(-2.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
        ])
        .text_size(px(11.))
        .line_height(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(gpui::hsla(
            0.,
            0.,
            1.,
            if key.modifier { 0.82 } else { 0.98 },
        ))
        .truncate()
        .child(key.label.clone())
}

/// Whether a key segment is typed words: not a shortcut, and with at least
/// one character that is not a key symbol, so a lone Shift or Return reads
/// as its key. The shortcut test matches the overlay's own.
fn is_typed_text(segment: &cap_project::KeyboardTrackSegment) -> bool {
    !is_shortcut(segment) && segment.display_text.chars().any(|c| !is_key_symbol(c))
}

fn is_key_symbol(c: char) -> bool {
    matches!(
        c,
        '⌘' | '⌥'
            | '⇧'
            | '⌃'
            | '⇪'
            | '⏎'
            | '↵'
            | '⇥'
            | '⌫'
            | '⌦'
            | '⎋'
            | '⇱'
            | '⇲'
            | '⇞'
            | '⇟'
            | '↑'
            | '↓'
            | '←'
            | '→'
            | '␣'
    )
}

/// A shortcut, as the overlay tells one from typing: it holds ⌃, ⌥ or ⌘,
/// or Shift when made by hand, or one key struck again and again, unless
/// each strike typed one more of the same character.
fn is_shortcut(segment: &cap_project::KeyboardTrackSegment) -> bool {
    if segment.display_text.contains(['⌃', '⌥', '⌘'])
        || cap_project::is_manual_shortcut_segment(segment)
    {
        return true;
    }
    let repeated = segment.keys.len() > 1
        && segment
            .keys
            .iter()
            .all(|key| key.key == segment.keys[0].key);
    if !repeated {
        return false;
    }
    let mut chars = segment.display_text.chars();
    let first = chars.next();
    let typed = segment.display_text.chars().count() == segment.keys.len()
        && chars.all(|c| Some(c) == first);
    !typed
}

/// The keys a segment's label shows, as the overlay draws them: a shortcut
/// made by hand keeps Shift as a key.
fn chip_keycaps(
    segment: &cap_project::KeyboardTrackSegment,
    style: KeycapStyle,
) -> Vec<keycaps::Keycap> {
    if cap_project::is_manual_shortcut_segment(segment) {
        keycaps::shortcut_keycaps(&segment.display_text, style)
    } else {
        keycaps::keycaps_for(&segment.display_text, style)
    }
}

/// How far a keyboard segment's label stays in from each edge: clear of the
/// trim handle's bar, which sits 5 to 8 px inside the edge.
const KEY_LABEL_INSET: f32 = 10.;
const KEY_CHIP_HEIGHT: f32 = 18.;
const KEY_CHIP_PAD_X: f32 = 5.;
const KEY_CHIP_MIN_WIDTH: f32 = 18.;
const KEY_CHIP_GAP: f32 = 3.;
/// The narrowest box typed words show in: a letter and an ellipsis.
const KEY_TEXT_MIN_WIDTH: f32 = 16.;
/// The narrowest box the keyboard glyph shows in.
const KEY_GLYPH_MIN_WIDTH: f32 = 12.;

/// The width of one key's keycap at the timeline's 11 px legend, from its
/// characters, erring wide so the legend fits the cap it is given.
fn key_chip_width(label: &str) -> f32 {
    let ink: f32 = label
        .chars()
        .map(|c| match c {
            ' ' => 3.5,
            c if c.is_ascii_uppercase() || c.is_ascii_digit() => 7.4,
            c if c.is_ascii_lowercase() => 6.4,
            c if c.is_ascii() => 4.8,
            // Key symbols and anything outside ASCII.
            _ => 10.5,
        })
        .sum();
    (ink + KEY_CHIP_PAD_X * 2.).max(KEY_CHIP_MIN_WIDTH)
}

/// The width of the quiet `+N` that stands for keys left out.
fn more_keys_width(more: usize) -> f32 {
    let digits = more.checked_ilog10().unwrap_or(0) + 1;
    7. + 6.6 * digits as f32
}

/// What a keyboard segment shows in `width` pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyLabel {
    /// The first `n` keys, and a count of the rest when some are left out.
    Keys {
        shown: usize,
        more: usize,
    },
    /// The typed words, cut short with an ellipsis if they must be.
    Text,
    Glyph,
    Nothing,
}

/// Whole keys only: as many of a shortcut's keys as fit, with a `+N` for
/// the rest, and failing that the keyboard glyph. Typed words show as text.
fn fit_key_label(typed: bool, keys: &[TimelineKey], width: f32) -> KeyLabel {
    let fallback = if width >= KEY_GLYPH_MIN_WIDTH {
        KeyLabel::Glyph
    } else {
        KeyLabel::Nothing
    };
    if typed || keys.is_empty() {
        return if width >= KEY_TEXT_MIN_WIDTH {
            KeyLabel::Text
        } else {
            fallback
        };
    }
    // `row[n]` is the width of the first `n` keys and the gaps between them.
    let row = |n: usize| -> f32 {
        keys[..n].iter().map(|key| key.width).sum::<f32>()
            + KEY_CHIP_GAP * n.saturating_sub(1) as f32
    };
    if row(keys.len()) <= width {
        return KeyLabel::Keys {
            shown: keys.len(),
            more: 0,
        };
    }
    (1..keys.len())
        .rev()
        .find(|&shown| row(shown) + KEY_CHIP_GAP + more_keys_width(keys.len() - shown) <= width)
        .map_or(fallback, |shown| KeyLabel::Keys {
            shown,
            more: keys.len() - shown,
        })
}

/// A keyboard segment's label: its keys or words, centred in the box left
/// between the trim handles.
fn render_key_label(
    theme: &Theme,
    color: Hsla,
    text: &SharedString,
    typed: bool,
    keys: &[TimelineKey],
    visible_width: f64,
    center_x: f64,
) -> gpui::Div {
    let width = (visible_width as f32 - KEY_LABEL_INSET * 2.).max(0.);
    let body = match fit_key_label(typed, keys, width) {
        KeyLabel::Keys { shown, more } => label_row()
            .gap(px(KEY_CHIP_GAP))
            .children(keys[..shown].iter().map(|key| key_chip(theme, color, key)))
            .when(more > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .line_height(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(with_alpha(seg_label(theme, color), 0.78))
                        .child(SharedString::from(format!("+{more}"))),
                )
            })
            .into_any_element(),
        KeyLabel::Text => label_row()
            .child(label_primary(theme, color).child(text.clone()))
            .into_any_element(),
        KeyLabel::Glyph => label_glyph(theme, color, "icons/keyboard.svg", 12.),
        KeyLabel::Nothing => return div(),
    };
    div().child(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(
                center_x as f32 - visible_width as f32 / 2. + KEY_LABEL_INSET
            ))
            .w(px(width))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(body),
    )
}

fn label_glyph(theme: &Theme, color: Hsla, path: &'static str, size: f32) -> AnyElement {
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(seg_label(theme, color))
        .into_any_element()
}

/// The eleven tracks' label bodies: a primary name and, where the track has
/// one, the value that qualifies it.
fn label_body(
    theme: &Theme,
    color: Hsla,
    segment: &Segment,
    tier: LabelTier,
    visible_width: f64,
) -> Option<AnyElement> {
    Some(match (&segment.detail, tier) {
        (
            SegmentDetail::Style { name, .. } | SegmentDetail::Image { name, .. },
            LabelTier::Full | LabelTier::Compact,
        ) => label_row()
            .child(label_primary(theme, color).child(name.clone()))
            .into_any_element(),
        (SegmentDetail::Style { .. }, LabelTier::Glyph) => {
            label_glyph(theme, color, "icons/palette.svg", 12.)
        }
        (SegmentDetail::Image { .. }, LabelTier::Glyph) => {
            label_glyph(theme, color, "icons/image.svg", 12.)
        }

        // -- Clip (`TL/ClipTrack.tsx:1255-1279`) --------------------------
        (
            SegmentDetail::Clip {
                name,
                source_duration,
                muted,
                cursor_hidden,
                voice_eq,
                ..
            },
            LabelTier::Full,
        ) => label_row()
            .child(label_primary(theme, color).child(name.clone()))
            .when(*muted, |this| {
                this.child(clip_badge(
                    theme,
                    color,
                    "icons/volume-x.svg",
                    tr::editor::timeline::segment::muted(),
                ))
            })
            .when(*cursor_hidden, |this| {
                this.child(clip_badge(
                    theme,
                    color,
                    "icons/mouse-pointer-ban.svg",
                    tr::editor::timeline::segment::cursor_hidden(),
                ))
            })
            .when(*voice_eq, |this| {
                this.child(clip_badge(
                    theme,
                    color,
                    "icons/sliders-horizontal.svg",
                    tr::editor::timeline::segment::voice_eq(),
                ))
            })
            .child(label_secondary(theme, color).child(format_clip_time(*source_duration)))
            .into_any_element(),
        (
            SegmentDetail::Clip {
                source_duration,
                muted,
                cursor_hidden,
                voice_eq,
                ..
            },
            LabelTier::Compact,
        ) => label_row()
            .gap(px(4.))
            .when(*muted, |this| {
                this.child(
                    svg()
                        .path("icons/volume-x.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(seg_label(theme, color)),
                )
            })
            .when(*cursor_hidden, |this| {
                this.child(
                    svg()
                        .path("icons/mouse-pointer-ban.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(seg_label(theme, color)),
                )
            })
            .when(*voice_eq, |this| {
                this.child(
                    svg()
                        .path("icons/sliders-horizontal.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(seg_label(theme, color)),
                )
            })
            .child(label_primary(theme, color).child(format_clip_time(*source_duration)))
            .into_any_element(),
        (SegmentDetail::Clip { muted: true, .. }, LabelTier::Glyph) => label_glyph(
            theme,
            color,
            "icons/volume-x.svg",
            (visible_width - 8.).clamp(8., 14.) as f32,
        ),
        (SegmentDetail::Clip { .. }, LabelTier::Glyph) => {
            return None;
        }

        // -- Zoom (`TL/ZoomTrack.tsx:696-723`) ----------------------------
        (SegmentDetail::Zoom { amount, automatic }, LabelTier::Full) => label_row()
            .child(label_primary(theme, color).child(SharedString::from(
                // The mode label only appears once the visible box is at
                // least 140px wide (`TL/ZoomTrack.tsx:700-704`).
                if visible_width >= 140. {
                    if *automatic {
                        tr::editor::timeline::segment::automatic_zoom()
                    } else {
                        tr::editor::timeline::segment::manual_zoom()
                    }
                } else {
                    tr::editor::timeline::track::zoom()
                },
            )))
            .child(label_secondary(theme, color).child(format!("{amount:.1}x")))
            .into_any_element(),
        (SegmentDetail::Zoom { amount, .. }, LabelTier::Compact) => label_row()
            .child(label_primary(theme, color).child(format!("{amount:.1}x")))
            .into_any_element(),
        (SegmentDetail::Zoom { .. }, LabelTier::Glyph) => {
            label_glyph(theme, color, "icons/search.svg", 12.)
        }

        // -- Scene (`TL/SceneTrack.tsx:543-566`) --------------------------
        (SegmentDetail::Scene { mode }, LabelTier::Full) => label_row()
            .child(label_primary(theme, color).child(tr::editor::timeline::track::scene()))
            .child(label_secondary(theme, color).child(scene_label(*mode)))
            .into_any_element(),
        (SegmentDetail::Scene { mode }, LabelTier::Compact) => label_row()
            .child(label_primary(theme, color).child(scene_label(*mode)))
            .into_any_element(),
        (SegmentDetail::Scene { mode }, LabelTier::Glyph) => {
            label_glyph(theme, color, scene_icon(*mode), 12.)
        }

        // -- 3D: the look's own name, then how long it runs ---------------
        (SegmentDetail::ThreeD { look }, LabelTier::Full) => label_row()
            .child(label_primary(theme, color).child(*look))
            .child(
                label_secondary(theme, color).child(format!("{:.1}s", segment.end - segment.start)),
            )
            .into_any_element(),
        // Too narrow for both: the first word of the look ("Glide", "Still").
        (SegmentDetail::ThreeD { look }, LabelTier::Compact) => label_row()
            .child(
                label_primary(theme, color).child(look.split_whitespace().next().unwrap_or("3D")),
            )
            .into_any_element(),
        (SegmentDetail::ThreeD { .. }, LabelTier::Glyph) => {
            label_glyph(theme, color, "icons/rotate-3d.svg", 12.)
        }

        // -- Text (`TL/TextTrack.tsx:428-481`) ----------------------------
        (
            SegmentDetail::Text {
                content,
                italic,
                bold,
                fullscreen,
                ..
            },
            LabelTier::Full | LabelTier::Compact,
        ) => label_row()
            .gap(px(6.))
            // A fullscreen text pauses the video: it leads with the same
            // glyph as the hold it cuts into the clip.
            .when(*fullscreen, |this| {
                this.child(
                    svg()
                        .path("icons/pause.svg")
                        .size(px(10.))
                        .flex_none()
                        .text_color(seg_label(theme, color)),
                )
            })
            .child(
                label_primary(theme, color)
                    .when(*bold, |this| this.font_weight(FontWeight::SEMIBOLD))
                    .when(*italic, |this| this.italic())
                    .child(content.clone()),
            )
            .into_any_element(),
        (SegmentDetail::Text { fullscreen, .. }, LabelTier::Glyph) => {
            if !*fullscreen {
                return None;
            }
            label_glyph(theme, color, "icons/pause.svg", 10.)
        }

        // -- Mask (`TL/MaskTrack.tsx:481-495`) ----------------------------
        (SegmentDetail::Mask { label }, LabelTier::Full) => label_row()
            .child(label_primary(theme, color).child(tr::editor::timeline::track::mask()))
            .child(label_secondary(theme, color).child(*label))
            .into_any_element(),
        (SegmentDetail::Mask { label }, LabelTier::Compact) => label_row()
            .child(label_primary(theme, color).child(*label))
            .into_any_element(),
        // The mask track passes no `glyph`.
        (SegmentDetail::Mask { .. }, LabelTier::Glyph) => return None,

        (
            SegmentDetail::Shape {
                kind,
                color: swatch,
                ..
            },
            LabelTier::Full | LabelTier::Compact,
        ) => label_row()
            .gap(px(6.))
            .child(
                svg()
                    .path(shape_kind_icon(*kind))
                    .size(px(12.))
                    .flex_none()
                    .text_color(seg_label(theme, color)),
            )
            .child(label_primary(theme, color).child(shape_kind_label(*kind)))
            // The shape's own colour, ringed so a dark or track-coloured
            // swatch still shows on the fill.
            .child(
                div()
                    .size(px(9.))
                    .flex_none()
                    .rounded_full()
                    .bg(*swatch)
                    .border_1()
                    .border_color(seg_label(theme, color).opacity(0.85)),
            )
            .into_any_element(),
        (SegmentDetail::Shape { kind, .. }, LabelTier::Glyph) => label_glyph(
            theme,
            color,
            shape_kind_icon(*kind),
            (visible_width - 8.).clamp(8., 12.) as f32,
        ),

        // -- Audio (`TL/AudioTrack.tsx:532-549`) --------------------------
        (SegmentDetail::Audio { name, .. }, LabelTier::Full) => label_row()
            .child(label_primary(theme, color).child(name.clone()))
            .child(
                label_secondary(theme, color).child(format_clip_time(segment.end - segment.start)),
            )
            .into_any_element(),
        (SegmentDetail::Audio { name, .. }, LabelTier::Compact) => label_row()
            .child(label_primary(theme, color).child(name.clone()))
            .into_any_element(),
        (SegmentDetail::Audio { .. }, LabelTier::Glyph) => return None,

        // -- Captions (`TL/CaptionsTrack.tsx:174-181, 268-272`) -----------
        // One row serves both tiers; it just clips against a smaller box.
        (SegmentDetail::Caption { text }, LabelTier::Full | LabelTier::Compact) => label_row()
            .child(label_primary(theme, color).child(text.clone()))
            .into_any_element(),
        (SegmentDetail::Caption { .. }, LabelTier::Glyph) => return None,

        // Key presses fit their own label: see `render_key_label`.
        (SegmentDetail::Keyboard { .. }, _) => return None,
    })
}

pub fn shape_kind_icon(kind: ShapeKind) -> &'static str {
    match kind {
        ShapeKind::Arrow => "icons/arrow-up-right.svg",
        ShapeKind::Line => "icons/slash.svg",
        ShapeKind::Rectangle => "icons/square.svg",
        ShapeKind::Ellipse => "icons/circle.svg",
        ShapeKind::Highlight => "icons/highlighter.svg",
        ShapeKind::Badge => "icons/circle-number.svg",
    }
}

pub fn shape_kind_label(kind: ShapeKind) -> &'static str {
    match kind {
        ShapeKind::Arrow => tr::editor::shape::kinds::arrow(),
        ShapeKind::Line => tr::editor::shape::kinds::line(),
        ShapeKind::Rectangle => tr::editor::shape::kinds::rectangle(),
        ShapeKind::Ellipse => tr::editor::shape::kinds::ellipse(),
        ShapeKind::Highlight => tr::editor::shape::kinds::highlight(),
        ShapeKind::Badge => tr::editor::shape::kinds::badge(),
    }
}

fn shape_swatch(segment: &cap_project::ShapeSegment) -> Hsla {
    let fill_first = match segment.kind {
        ShapeKind::Highlight | ShapeKind::Badge => segment.fill,
        _ => segment.fill && segment.stroke_width <= 0.,
    };
    let color = if fill_first {
        &segment.fill_color
    } else {
        &segment.stroke_color
    };
    parse_hex_color(color).unwrap_or_else(gpui::white)
}

/// The clip's state badges -- muted, cursor hidden (`TL/ClipTrack.tsx`).
fn clip_badge(
    theme: &Theme,
    color: Hsla,
    icon: &'static str,
    label: &'static str,
) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .px(px(5.))
        .rounded(px(4.))
        .bg(Hsla::from(theme.editor.badge_fill(gpui::Rgba::from(color))))
        .text_size(px(10.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(Hsla::from(theme.editor.badge_ink(gpui::Rgba::from(color))))
        .child(
            svg()
                .path(icon)
                .size(px(10.))
                .flex_none()
                .text_color(Hsla::from(theme.editor.badge_ink(gpui::Rgba::from(color)))),
        )
        .child(label)
}

/// The playhead's own x is clamped to the timeline width so it parks at the
/// right edge instead of running off it:
/// `translateX(min((playbackTime - position) / secsPerPixel, timelineWidth))`
/// (`TL/index.tsx:1287-1291`). Only the **upper** bound is clamped, so a
/// playhead left of the viewport really does run off the left edge and the
/// container's `overflow-hidden` is what hides it.
pub fn playhead_offset(view: TimelineView, content_width: f32) -> f32 {
    let secs_per_pixel = view.transform.secs_per_pixel(content_width);
    ((((view.playhead - view.transform.position) / secs_per_pixel) as f32).min(content_width))
        .max(-content_width)
}

/// The hover ghost's offset (`TL/index.tsx:1246-1267`): shown only while
/// paused, with no `splitPreview` in flight, and **not** clamped at either end.
pub fn ghost_offset(view: TimelineView, content_width: f32) -> Option<f32> {
    if view.playing {
        return None;
    }
    let secs_per_pixel = view.transform.secs_per_pixel(content_width);
    view.preview_time
        .map(|time| ((time - view.transform.position) / secs_per_pixel) as f32)
}

/// The playhead: a 1px column from the ruler's baseline to the bottom of the
/// card, with a 12px head ringed in the card's own colour so it reads as a
/// knob rather than a dot on the line. gpui has no outline, so the ring is a
/// wider circle of card painted under the head.
pub fn render_playhead(theme: &Theme, x: f32, opacity: f32) -> AnyElement {
    let color = Hsla::from(theme.editor.playhead);
    render_line(
        color,
        x,
        opacity,
        Some((12., color, theme.editor.window.into())),
    )
}

/// The hover preview line (`TL/index.tsx:1255-1277`).
pub fn render_preview_line(theme: &Theme, x: f32) -> AnyElement {
    let color = with_alpha(Hsla::from(theme.editor.text_3), 0.5);
    render_line(color, x, 1., Some((10., color, theme.editor.window.into())))
}

fn render_line(color: Hsla, x: f32, opacity: f32, head: Option<(f32, Hsla, Hsla)>) -> AnyElement {
    div()
        .absolute()
        // `left: ${TIMELINE_PADDING + TRACK_GUTTER}px` (`TL/index.tsx:1285`),
        // measured from the card's padding box -- which is where gpui resolves
        // an absolutely positioned child from too.
        .left(px(TIMELINE_PADDING + TRACK_GUTTER + x))
        .top(px(PLAYHEAD_TOP_OFFSET))
        .bottom_0()
        .w(px(1.))
        .opacity(opacity)
        .bg(color)
        .children(head.map(|(size, fill, ring)| {
            let ring_size = size + 4.;
            div()
                .absolute()
                .top(px(-ring_size / 2.))
                .left(px(-(ring_size - 1.) / 2.))
                .size(px(ring_size))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(ring)
                .child(div().size(px(size)).rounded_full().bg(fill))
        }))
        .into_any_element()
}

/// `zoomDelta = (e.deltaY * Math.sqrt(transform().zoom)) / 30`
/// (`TL/index.tsx:1191`). `deltaY` is the **DOM** sign convention: positive is
/// a scroll downwards, which zooms *out*.
pub fn wheel_zoom_delta(dom_delta_y: f64, zoom: f64) -> f64 {
    dom_delta_y * zoom.max(0.).sqrt() / 30.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_track_label_and_value_reads_at_aa_contrast_in_both_themes() {
        use crate::theme::{EditorPalette, mix, relative_luminance};
        let contrast = |a: gpui::Rgba, b: gpui::Rgba| {
            let (a, b) = (relative_luminance(a), relative_luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        let tracks = [
            track_color::CLIP,
            track_color::ZOOM,
            track_color::CAPTION,
            track_color::KEYBOARD,
            track_color::STYLE,
            track_color::IMAGE,
            track_color::TEXT,
            track_color::MASK,
            track_color::SHAPE,
            track_color::SCENE,
            track_color::AUDIO,
            track_color::THREE_D,
        ];
        for palette in [EditorPalette::light(), EditorPalette::dark()] {
            let colors = tracks
                .into_iter()
                .map(gpui::rgb)
                .chain([gpui::rgb(track_color::MUTED)]);
            for color in colors {
                let badge = palette.badge_fill(color);
                assert!(
                    contrast(palette.badge_ink(color), badge) >= 4.5,
                    "badge {color:?}: {:.2}",
                    contrast(palette.badge_ink(color), badge)
                );
                for fill in palette.seg_text_band(color) {
                    for text in [palette.seg_label(color), palette.seg_muted(color)] {
                        let ink = mix(fill, gpui::Rgba { a: 1., ..text }, text.a);
                        assert!(
                            contrast(ink, fill) >= 4.5,
                            "{color:?}: {:.2}",
                            contrast(ink, fill)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_clip_label_steps_past_a_hold_at_its_start() {
        let (width, center) = label_box_clear_of(1000., 500., &[(0., 150.)]);
        assert_eq!(width, 850.);
        assert_eq!(center, 575.);
    }

    #[test]
    fn a_clip_label_takes_the_first_gap_wide_enough() {
        let (width, center) = label_box_clear_of(1000., 500., &[(0., 150.), (170., 400.)]);
        assert_eq!(width, 600.);
        assert_eq!(center, 700.);
    }

    #[test]
    fn a_clip_label_without_holds_keeps_the_visible_box() {
        assert_eq!(label_box_clear_of(320., 160., &[]), (320., 160.));
        assert_eq!(
            label_box_clear_of(320., 160., &[(400., 500.)]),
            (320., 160.)
        );
    }

    #[test]
    fn a_clip_fully_held_shows_no_label() {
        assert_eq!(label_box_clear_of(200., 100., &[(0., 200.)]).0, 0.);
    }

    const AUDIO_SAMPLE_RATE: usize = 48_000;

    // -- The ruler ----------------------------------------------------------

    #[test]
    fn the_clock_and_ruler_show_hours_from_an_hour_on() {
        assert_eq!(format_time(0.), "0:00");
        assert_eq!(format_time(95.7), "1:35");
        assert_eq!(format_time(3599.9), "59:59");
        assert_eq!(format_time(3600.), "1:00:00");
        assert_eq!(format_time(3905.), "1:05:05");
        assert_eq!(format_time(5400.), "1:30:00");
        assert_eq!(format_time(36000.), "10:00:00");
        assert_eq!(format_time(-3.), "0:00");
    }

    #[test]
    fn clip_markings_stop_at_the_clip_edge() {
        // A 30s clip 10 minutes into a fully zoomed-out 30-minute timeline:
        // only the line on the clip's own first frame draws inside it.
        let secs_per_pixel = 1800. / 1400.;
        let width = (30. / secs_per_pixel) as f32;
        let xs = clip_marking_xs(600., 600., &[], 0., 1800., secs_per_pixel, width);
        assert!(xs.iter().all(|x| (0. ..=width).contains(x)));
        assert_eq!(xs.len(), 1);

        // With a hold the grid is still mapped through it, and still clipped.
        // Holds reach `clip_marking_xs` clip-relative (segment start at 600).
        let holds = [(5., 10.)];
        let xs = clip_marking_xs(600., 0., &holds, 590., 20., 0.02, 500.);
        assert!(xs.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(xs.iter().all(|x| (0. ..=500.).contains(x)));
        assert_eq!(xs.len(), 6);
    }

    #[test]
    fn marking_resolution_walks_the_ladder() {
        assert_eq!(marking_resolution(5.0), 0.5);
        assert_eq!(marking_resolution(10.0), 0.5);
        // 10.5 / 0.5 = 21 > 20, so it steps up.
        assert_eq!(marking_resolution(10.5), 1.0);
        assert_eq!(marking_resolution(20.0), 1.0);
        assert_eq!(marking_resolution(20.5), 2.5);
        assert_eq!(marking_resolution(50.0), 2.5);
        assert_eq!(marking_resolution(50.5), 5.0);
        assert_eq!(marking_resolution(100.0), 5.0);
        assert_eq!(marking_resolution(100.5), 10.0);
        assert_eq!(marking_resolution(200.0), 10.0);
        assert_eq!(marking_resolution(200.5), 30.0);
        assert_eq!(marking_resolution(600.5), 60.0);
        assert_eq!(marking_resolution(2_400.0), 120.0);
        assert_eq!(marking_resolution(5_000.0), 300.0);
        assert_eq!(marking_resolution(7_200.0), 600.0);
        assert_eq!(marking_resolution(500_000.0), 3_600.0);
        // Degenerate zooms must not panic or pick something absurd.
        assert_eq!(marking_resolution(0.0), 0.5);
        assert_eq!(marking_resolution(f64::INFINITY), 3_600.0);
    }

    #[test]
    fn ruler_labels_follow_window_width_without_changing_the_tick_grid() {
        for zoom in [5., 17.705, 44., 100., 650., 3_600., 52_000.] {
            for position in [0., 7.4, 3599.9, 36_000.] {
                let transform = Transform { zoom, position };
                let grid = marking_resolution(zoom);
                for viewport in [512., 800., 1024., 1536.] {
                    let scale = transform.secs_per_pixel(content_width(viewport));
                    let (width, interval) = ruler_labels(transform, scale, grid);
                    assert_eq!(interval.fract(), 0.);
                    assert_eq!(interval % grid, 0.);
                    assert!(interval / scale >= 1.5 * width + 4.);
                }
            }
        }
        let transform = Transform::initial(17.705);
        let interval = |viewport| {
            ruler_labels(
                transform,
                transform.secs_per_pixel(content_width(viewport)),
                1.,
            )
            .1
        };
        assert_eq!(interval(512.), 3.);
        assert_eq!(interval(1024.), 1.);
    }

    #[test]
    fn a_long_recording_fits_with_a_readable_ruler() {
        let total = 2_400.0;
        let transform = Transform::fit_all(total);
        assert_eq!(transform.zoom, total);
        assert_eq!(transform.position, 0.0);
        let resolution = marking_resolution(transform.zoom);
        assert!(transform.zoom / resolution <= MAX_TIMELINE_MARKINGS);
    }

    #[test]
    fn fitting_a_range_puts_it_in_view_with_room_either_side() {
        let total = 2_400.0;
        let transform = Transform::fit_range(600.0, 900.0, total);
        assert!((transform.zoom - 330.0).abs() < 1e-9, "{transform:?}");
        assert!((transform.position - 585.0).abs() < 1e-9, "{transform:?}");
        assert_eq!(Transform::fit_range(900.0, 600.0, total), transform);
        assert!(Transform::fit_range(10.0, 10.1, total).zoom >= MAX_ZOOM_IN);
    }

    /// The ruler's tick grid is absolute, not viewport-relative: panning by a
    /// fraction of a resolution step slides the marks, it does not renumber
    /// them.
    #[test]
    fn ruler_marks_sit_on_the_absolute_resolution_grid() {
        let resolution = marking_resolution(15.0);
        assert_eq!(resolution, 1.0);
        let position = 7.4;
        let offset = position % resolution;
        let first = position - offset;
        assert!((first - 7.0).abs() < 1e-9, "{first}");
        let second = first + resolution;
        assert!((second - 8.0).abs() < 1e-9, "{second}");
    }

    // -- The transform ------------------------------------------------------

    #[test]
    fn initial_zoom_is_the_zoom_out_limit() {
        assert_eq!(Transform::initial(15.9).zoom, 15.9);
        assert_eq!(Transform::initial(0.0).position, 0.0);
        assert_eq!(Transform::initial(3_600.0).zoom, 3_600.0);
    }

    #[test]
    fn restored_transform_keeps_the_saved_view_and_clamps_to_the_timeline() {
        let saved = Transform {
            zoom: 17.05,
            position: 12.5,
        };
        assert_eq!(Transform::restored(saved, 61.0), Some(saved));
        let shorter = Transform::restored(saved, 10.0).unwrap();
        assert_eq!(shorter.zoom, 10.0);
        assert_eq!(shorter.position, 4.0);
        assert_eq!(Transform::restored(Transform::default(), 61.0), None);
    }

    #[test]
    fn zoom_clamps_to_max_zoom_in_and_the_zoom_out_limit() {
        let total = 60.0;
        let mut transform = Transform::initial(total);
        transform.update_zoom(0.001, 0., total);
        assert_eq!(transform.zoom, MAX_ZOOM_IN);
        transform.update_zoom(9_000., 0., total);
        assert_eq!(transform.zoom, 60.0);
        // The order of the clamp matters: on a project shorter than
        // MAX_ZOOM_IN the floor wins and the viewport shows more than exists.
        let mut short = Transform::initial(1.0);
        short.update_zoom(0.5, 0., 1.0);
        assert_eq!(short.zoom, MAX_ZOOM_IN);
    }

    /// `updateZoom` keeps `origin` at the same fractional x across the change.
    #[test]
    fn zooming_keeps_the_origin_under_the_same_pixel() {
        let total = 100.0;
        let mut transform = Transform {
            zoom: 40.,
            position: 20.,
        };
        // The origin sits a quarter of the way across the viewport.
        let origin = 30.0;
        let before = (origin - transform.position) / transform.zoom;
        transform.update_zoom(20., origin, total);
        let after = (origin - transform.position) / transform.zoom;
        assert!((before - after).abs() < 1e-9, "{before} vs {after}");
        assert_eq!(transform.zoom, 20.);
        assert!(
            (transform.position - 25.).abs() < 1e-9,
            "{}",
            transform.position
        );
    }

    /// `originPercentage` is capped at 1, so an origin past the right edge
    /// pins to the edge rather than flying off.
    #[test]
    fn an_origin_past_the_viewport_pins_to_its_right_edge() {
        let total = 100.0;
        let mut transform = Transform {
            zoom: 10.,
            position: 0.,
        };
        transform.update_zoom(5., 80., total);
        // originPercentage = min(1, 80/10) = 1, so position = 80 - 5 = 75.
        assert!(
            (transform.position - 75.).abs() < 1e-9,
            "{}",
            transform.position
        );
    }

    #[test]
    fn an_origin_before_the_viewport_pins_to_its_left_edge() {
        let mut transform = Transform {
            zoom: 10.,
            position: 20.,
        };

        transform.update_zoom(20., 5., 100.);

        assert_eq!(transform.zoom, 20.);
        assert_eq!(transform.position, 5.);
    }

    #[test]
    fn position_clamps_to_zero_and_to_the_content_end_plus_four() {
        let total = 60.0;
        let mut transform = Transform {
            zoom: 10.,
            position: 0.,
        };
        transform.set_position(-40., total);
        assert_eq!(transform.position, 0.);
        transform.set_position(10_000., total);
        // `max(zoomOutLimit, totalDuration) + 4 - zoom`.
        assert_eq!(transform.position, 60. + 4. - 10.);
        // Zoomed all the way out there is nowhere to pan except the 4s of
        // slack.
        let mut wide = Transform::initial(total);
        wide.set_position(100., total);
        assert_eq!(wide.position, 4.);
    }

    #[test]
    fn a_long_project_zooms_out_whole_and_pans_to_its_end() {
        let total = 1_800.0;
        let mut transform = Transform::initial(total);
        assert_eq!(transform.zoom, total);
        transform.update_zoom(600., 0., total);
        transform.set_position(10_000., total);
        assert_eq!(transform.position, 1_800. + 4. - 600.);
    }

    #[test]
    fn the_slider_is_logarithmic_between_the_whole_recording_and_the_floor() {
        let total = 60.0;
        let out = Transform::initial(total);
        assert_eq!(out.slider_fraction(total), 0.0, "fully out is fully left");
        let mut halfway = out;
        halfway.apply_slider(0.5, 0., total);
        assert!((halfway.zoom - (60.0f64 * 3.0).sqrt()).abs() < 1e-9);
        assert!((halfway.slider_fraction(total) - 0.5).abs() < 1e-6);
        let mut all_the_way = out;
        all_the_way.apply_slider(1.0, 0., total);
        assert!((all_the_way.zoom - MAX_ZOOM_IN).abs() < 1e-9);
        assert!((all_the_way.slider_fraction(total) - 1.0).abs() < 1e-6);

        let long = 2_400.0;
        let mut middle = Transform::initial(long);
        middle.apply_slider(0.5, 0., long);
        assert!((middle.zoom - (2_400.0f64 * 3.0).sqrt()).abs() < 1e-6);

        assert_eq!(Transform::initial(2.0).slider_fraction(2.0), 0.0);
    }

    /// `Mod+=` is `zoom / 1.1` and `Mod+-` is `zoom * 1.1`, both anchored on
    /// `editorState.playbackTime` (`Player.tsx:256-271`) -- **not** on the
    /// pointer, and not on `previewTime`.
    #[test]
    fn the_keyboard_zoom_steps_are_a_tenth_either_way() {
        let total = 60.0;
        let mut transform = Transform::initial(total);
        let playhead = 12.0;
        transform.update_zoom(transform.zoom / 1.1, playhead, total);
        assert!(
            (transform.zoom - 60. / 1.1).abs() < 1e-9,
            "{}",
            transform.zoom
        );
        transform.update_zoom(transform.zoom * 1.1, playhead, total);
        assert!((transform.zoom - 60.).abs() < 1e-9, "{}", transform.zoom);
    }

    /// The wheel's zoom step (`TL/index.tsx:1191`):
    /// `zoomDelta = deltaY * sqrt(zoom) / 30`, applied as `zoom + zoomDelta`.
    #[test]
    fn the_wheel_zoom_step_scales_with_the_square_root_of_the_zoom() {
        let delta_y = 30.0;
        assert!((wheel_zoom_delta(delta_y, 100.) - 10.).abs() < 1e-9);
        assert!((wheel_zoom_delta(delta_y, 25.) - 5.).abs() < 1e-9);
        // Scrolling the other way zooms in.
        assert!(wheel_zoom_delta(-delta_y, 100.) < 0.);
    }

    #[test]
    fn opening_zoom_keeps_the_editing_scale_and_fit_shows_the_whole_recording() {
        for total in [0.5_f64, 5.0, 15.9, 2_520.0, 8_637.0] {
            let mut transform = Transform::initial(total);
            transform.fit_on_mount(1111., total);
            assert_eq!(transform.zoom, total.min(1111. / 80.), "duration {total}");
            assert_eq!(transform.position, 0., "duration {total}");
            let fitted = Transform::fit_all(total);
            assert_eq!(fitted.zoom, total);
            assert_eq!(fitted.position, 0.);
        }
    }

    #[test]
    fn mount_without_preparing_duration_matches_reopened_timeline() {
        let viewport_width = 1200.;
        let width = content_width(viewport_width);
        for total in [0.5, 9.5, 60., 8_637.] {
            let mut first_open = Transform::default();
            first_open.fit_on_mount(width, total);
            let mut reopened = Transform::initial(total);
            reopened.fit_on_mount(width, total);

            assert_eq!(first_open, reopened, "duration {total}");
            let visible_end = total.min(first_open.zoom);
            let clip_width = (visible_end / first_open.secs_per_pixel(width)) as f32;
            assert!(clip_width.is_finite() && clip_width > 0.);
            let midpoint = time_from_x(
                content_left() + clip_width / 2.,
                viewport_width,
                first_open,
                total,
            );
            assert!((midpoint - visible_end / 2.).abs() < 0.0001);
        }
    }

    #[test]
    fn mount_preserves_an_existing_preparing_timeline_viewport() {
        let mut transform = Transform::initial(60.);
        transform.update_zoom(5., 0., 60.);
        transform.set_position(20., 60.);
        let before = transform;

        transform.fit_on_mount(content_width(1200.), 60.);

        assert_eq!(transform, before);
    }

    // -- Geometry -----------------------------------------------------------

    /// The editor's default width: 1275 minus 16 (slot), 24 (the card's
    /// hairline and padding), 4 (`pr-1`) and 136 (gutter) = 1095px of track
    /// content starting at x = 156, with the ruler's own strip four pixels
    /// wider.
    #[test]
    fn the_content_column_carries_the_scroll_bodys_padding() {
        assert_eq!(content_width(1275.), 1095.);
        assert_eq!(ruler_width(1275.), 1099.);
        assert_eq!(content_left(), 156.);
    }

    #[test]
    fn a_click_maps_x_to_time_through_the_transform() {
        let width = 1275.;
        let total = 60.0;
        let transform = Transform::initial(total);
        let content = content_width(width);

        assert!(time_from_x(content_left(), width, transform, total).abs() < 1e-9);
        let end = time_from_x(content_left() + content, width, transform, total);
        assert!((end - total).abs() < 1e-6, "{end}");
        let middle = time_from_x(content_left() + content / 2., width, transform, total);
        assert!((middle - total / 2.).abs() < 1e-6, "{middle}");
    }

    #[test]
    fn a_click_snaps_to_zero_and_clamps() {
        let width = 1275.;
        let total = 60.0;
        let transform = Transform::initial(total);
        assert_eq!(
            time_from_x(content_left() + 9., width, transform, total),
            0.0
        );
        assert!(time_from_x(content_left() + 11., width, transform, total) > 0.0);
        assert_eq!(time_from_x(0., width, transform, total), 0.0);
        assert_eq!(time_from_x(9_000., width, transform, total), total);
    }

    /// A panned viewport moves the mapping with it -- `position` is seconds at
    /// the left edge.
    #[test]
    fn a_click_respects_the_transform_position() {
        let width = 1275.;
        let transform = Transform {
            zoom: 10.,
            position: 20.,
        };
        let time = time_from_x(
            content_left() + content_width(width) / 2.,
            width,
            transform,
            600.,
        );
        assert!((time - 25.0).abs() < 1e-6, "{time}");
    }

    /// The hover preview is *not* the click mapping: outside the content
    /// column it clears rather than clamping, and it has no upper bound.
    #[test]
    fn the_hover_preview_clears_outside_the_content_column() {
        let width = 1275.;
        let transform = Transform::initial(60.);
        assert_eq!(
            preview_time_from_x(content_left() - 1., width, transform),
            None
        );
        assert_eq!(
            preview_time_from_x(content_left() + content_width(width) + 1., width, transform),
            None
        );
        assert_eq!(
            preview_time_from_x(content_left() + 5., width, transform),
            Some(0.)
        );
        let middle =
            preview_time_from_x(content_left() + content_width(width) / 2., width, transform);
        assert!((middle.unwrap() - 30.).abs() < 1e-6);
    }

    /// A key press that runs past a later one that outlasts it is drawn,
    /// and hit, only up to it; the last press keeps its full length.
    #[test]
    fn key_presses_end_where_one_that_outlasts_them_begins() {
        let press = |start: f64, end: f64| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Keyboard {
                text: SharedString::new_static("a"),
                typed: true,
                keys: Arc::from(Vec::new()),
            },
        };
        let segments = [press(1., 3.), press(0., 2.), press(5., 6.), press(1., 1.5)];
        let drawn = drawn_segments(TrackKind::Keyboard, &segments, 0.01);
        assert_eq!(drawn[0].end, 3.);
        assert!((drawn[1].end - 0.98).abs() < 1e-9);
        assert_eq!(drawn[2].end, 6.);
        // Two presses starting together don't clip each other.
        assert_eq!(drawn[3].end, 1.5);
        assert!(matches!(
            drawn_segments(TrackKind::Zoom, &segments, 0.01),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// A press that starts later and ends first hands the screen back, so it
    /// does not end the longer one; a press that outlasts it does.
    #[test]
    fn a_key_press_is_ended_only_by_one_that_outlasts_it() {
        let press = |start: f64, end: f64| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Keyboard {
                text: SharedString::new_static("a"),
                typed: true,
                keys: Arc::from(Vec::new()),
            },
        };
        let inside = [press(0., 5.), press(1., 2.)];
        let drawn = drawn_segments(TrackKind::Keyboard, &inside, 0.01);
        assert_eq!(drawn[0].end, 5.);
        assert_eq!(drawn[1].end, 2.);

        let then_outlasted = [press(0., 5.), press(1., 2.), press(3., 6.)];
        let drawn = drawn_segments(TrackKind::Keyboard, &then_outlasted, 0.01);
        assert!((drawn[0].end - 2.98).abs() < 1e-9);
        assert_eq!(drawn[1].end, 2.);
        assert_eq!(drawn[2].end, 6.);
    }

    /// A press dragged inside a longer one sits earlier in the track's order
    /// than the press around it, which is painted over it: the longer one
    /// still stops where it starts, so it stays in view and in reach.
    #[test]
    fn a_key_press_dragged_inside_a_longer_one_still_ends_it() {
        let press = |start: f64, end: f64| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Keyboard {
                text: SharedString::new_static("a"),
                typed: true,
                keys: Arc::from(Vec::new()),
            },
        };
        let dragged_inside = [press(1.5, 2.), press(1., 3.)];
        let drawn = drawn_segments(TrackKind::Keyboard, &dragged_inside, 0.01);
        assert_eq!(drawn[0].end, 2.);
        assert!((drawn[1].end - 1.48).abs() < 1e-9);
    }

    /// The few pixels a cut-short press keeps never reach past its own end,
    /// which is where a trim of it starts from.
    #[test]
    fn a_short_key_press_is_never_drawn_past_its_own_end() {
        let press = |start: f64, end: f64| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Keyboard {
                text: SharedString::new_static("a"),
                typed: true,
                keys: Arc::from(Vec::new()),
            },
        };
        let segments = [press(0., 0.2), press(0.16, 0.32)];
        let drawn = drawn_segments(TrackKind::Keyboard, &segments, 0.1);
        assert_eq!(drawn[0].end, 0.2);
        assert_eq!(drawn[1].end, 0.32);
        let drawn = drawn_segments(TrackKind::Keyboard, &segments, 0.01);
        assert!((drawn[0].end - 0.14).abs() < 1e-9);
    }

    // -- Labels -------------------------------------------------------------

    fn timeline_keys(labels: &[&'static str]) -> Vec<TimelineKey> {
        labels
            .iter()
            .map(|label| TimelineKey::new(SharedString::new_static(label), false))
            .collect()
    }

    /// A shortcut shows every key it has room for, whole, then a count of
    /// the keys left out, then the keyboard glyph, then nothing.
    #[test]
    fn key_segments_show_whole_keys_and_count_the_rest() {
        let keys = timeline_keys(&["⌘", "⇧", "P"]);
        let all = keys.iter().map(|key| key.width).sum::<f32>() + KEY_CHIP_GAP * 2.;
        assert_eq!(
            fit_key_label(false, &keys, all),
            KeyLabel::Keys { shown: 3, more: 0 }
        );
        let two_and_more = keys[0].width + keys[1].width + KEY_CHIP_GAP * 2. + more_keys_width(1);
        assert!(two_and_more < all);
        assert_eq!(
            fit_key_label(false, &keys, all - 1.),
            KeyLabel::Keys { shown: 2, more: 1 }
        );
        assert_eq!(
            fit_key_label(false, &keys, two_and_more - 1.),
            KeyLabel::Keys { shown: 1, more: 2 }
        );
        let one_and_more = keys[0].width + KEY_CHIP_GAP + more_keys_width(2);
        assert_eq!(
            fit_key_label(false, &keys, one_and_more),
            KeyLabel::Keys { shown: 1, more: 2 }
        );
        assert_eq!(
            fit_key_label(false, &keys, one_and_more - 1.),
            KeyLabel::Glyph
        );
        assert_eq!(
            fit_key_label(false, &keys, KEY_GLYPH_MIN_WIDTH - 1.),
            KeyLabel::Nothing
        );
        // Whatever the width, the keys shown and the count fit inside it.
        for width in 0..200 {
            let width = width as f32;
            if let KeyLabel::Keys { shown, more } = fit_key_label(false, &keys, width) {
                let used = keys[..shown].iter().map(|key| key.width).sum::<f32>()
                    + KEY_CHIP_GAP * (shown - 1) as f32
                    + if more > 0 {
                        KEY_CHIP_GAP + more_keys_width(more)
                    } else {
                        0.
                    };
                assert!(used <= width, "{width}: {used}");
                assert_eq!(shown + more, keys.len());
            }
        }
    }

    /// Typed words read as text down to a letter and an ellipsis.
    #[test]
    fn typed_key_segments_read_as_words() {
        let keys = timeline_keys(&["hello"]);
        assert_eq!(fit_key_label(true, &keys, 200.), KeyLabel::Text);
        assert_eq!(
            fit_key_label(true, &keys, KEY_TEXT_MIN_WIDTH),
            KeyLabel::Text
        );
        assert_eq!(
            fit_key_label(true, &keys, KEY_TEXT_MIN_WIDTH - 1.),
            KeyLabel::Glyph
        );
        assert_eq!(fit_key_label(false, &[], 40.), KeyLabel::Text);
    }

    /// A key's cap grows with its legend and never shrinks below a square.
    #[test]
    fn key_chips_size_to_their_legend() {
        assert_eq!(key_chip_width("P"), KEY_CHIP_MIN_WIDTH);
        assert!(key_chip_width("⌘") >= KEY_CHIP_MIN_WIDTH);
        assert!(key_chip_width("Backspace") > key_chip_width("Tab"));
        assert!(key_chip_width("Shift") > KEY_CHIP_MIN_WIDTH);
        assert_eq!(more_keys_width(9), more_keys_width(1));
        assert!(more_keys_width(10) > more_keys_width(9));
    }

    /// Words are typed text; a shortcut, or a special key alone, is keys.
    #[test]
    fn key_segments_tell_typing_from_shortcuts() {
        let segment = |text: &str, keys: &[&str]| cap_project::KeyboardTrackSegment {
            display_text: text.to_string(),
            keys: keys
                .iter()
                .map(|key| cap_project::KeyPressDisplay {
                    key: key.to_string(),
                    time_offset: 0.,
                })
                .collect(),
            id: String::new(),
            start: 0.,
            end: 1.,
            fade_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
            uppercase_override: None,
        };
        assert!(is_typed_text(&segment("hello", &["h", "e", "l", "l", "o"])));
        assert!(is_typed_text(&segment("⌫e", &["Backspace", "e"])));
        assert!(is_typed_text(&segment("aa", &["a", "a"])));
        assert!(!is_typed_text(&segment("⌘C", &["Meta", "c"])));
        assert!(!is_typed_text(&segment("⇧", &["Shift"])));
        assert!(!is_typed_text(&segment("⏎", &["Enter"])));
        assert!(!is_typed_text(&segment("⎋", &["Escape", "Escape"])));
    }

    /// A shortcut made by hand with Shift alone held is keys, Shift among
    /// them; recorded, Shift before a letter stays a capital typed.
    #[test]
    fn a_shift_shortcut_made_by_hand_reads_as_keys() {
        let segment = |id: String, text: &str, keys| cap_project::KeyboardTrackSegment {
            display_text: text.to_string(),
            keys,
            id,
            start: 0.,
            end: 1.,
            fade_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
            uppercase_override: None,
        };
        let labels = |segment: &cap_project::KeyboardTrackSegment| -> Vec<String> {
            chip_keycaps(segment, KeycapStyle::MacOs)
                .into_iter()
                .map(|cap| cap.label)
                .collect()
        };
        for (text, keys) in [
            ("⇧F5", ["⇧", "F5"]),
            ("⇧⇥", ["⇧", "⇥"]),
            ("⇧A", ["⇧", "A"]),
            ("⌘B", ["⌘", "B"]),
        ] {
            let made = segment(
                format!("{}1", cap_project::MANUAL_KEYBOARD_PREFIX),
                text,
                cap_project::manual_key_presses(text),
            );
            assert!(!is_typed_text(&made), "{text}");
            assert_eq!(labels(&made), keys);
        }
        for (text, key, keys) in [("⇧F5", "F5", "F5"), ("⇧A", "a", "A")] {
            let recorded = segment(
                "kb-1".to_string(),
                text,
                vec![cap_project::KeyPressDisplay {
                    key: key.to_string(),
                    time_offset: 300.,
                }],
            );
            assert!(is_typed_text(&recorded), "{text}");
            assert_eq!(labels(&recorded), [keys]);
        }
    }

    /// `useSegmentVisibleBox`: a segment wider than the viewport has its true
    /// centre off screen, so the label anchors to the middle of the *visible*
    /// slice instead.
    #[test]
    fn a_label_anchors_to_the_visible_slice_of_a_wide_segment() {
        let transform = Transform {
            zoom: 10.,
            position: 0.,
        };
        let secs_per_pixel = transform.secs_per_pixel(1000.);
        // A 100s segment in a 10s viewport: 1000px visible of a 10000px box.
        let (width, center) = visible_box(0., 100., transform, secs_per_pixel);
        assert!((width - 1000.).abs() < 1e-6, "{width}");
        // Centre of the visible slice, not of the segment.
        assert!((center - 500.).abs() < 1e-6, "{center}");

        // Scrolled to the middle: the visible slice moves with it.
        let scrolled = Transform {
            zoom: 10.,
            position: 40.,
        };
        let (_, center) = visible_box(0., 100., scrolled, secs_per_pixel);
        assert!((center - 4_500.).abs() < 1e-6, "{center}");
    }

    /// The margin shrinks with the visible slice so a segment hanging off the
    /// left edge keeps its label on screen.
    #[test]
    fn a_sliver_of_a_segment_still_gets_a_label_position() {
        let transform = Transform {
            zoom: 10.,
            position: 0.,
        };
        let secs_per_pixel = transform.secs_per_pixel(1000.);
        // Only the last 0.2s of a 50s segment starting at -49.8 is visible.
        let (width, center) = visible_box(-49.8, 0.2, transform, secs_per_pixel);
        assert!((width - 20.).abs() < 1e-6, "{width}");
        assert!(center > 0., "{center}");
        assert!(center <= 5_000., "{center}");
    }

    // -- The model ----------------------------------------------------------

    #[test]
    fn lane_counts_follow_the_highest_used_lane() {
        let segment = |lane: u32| Segment {
            start: 0.,
            end: 1.,
            lane,
            detail: SegmentDetail::Mask { label: "Highlight" },
        };
        assert_eq!(lane_count(&[]), 0);
        assert_eq!(lane_count(&[segment(0)]), 1);
        // A gap still produces the rows below it -- lane 1 exists because
        // lane 2 is used.
        assert_eq!(lane_count(&[segment(0), segment(2)]), 3);
    }

    #[test]
    fn holds_push_a_gapless_timestamp_into_output_time() {
        let holds = [(2.0, 5.0), (8.0, 9.0)];
        assert_eq!(effective_to_output(&holds, 1.0), 1.0);
        // Landing exactly on a hold's start still passes it.
        assert_eq!(effective_to_output(&holds, 2.0), 5.0);
        assert_eq!(effective_to_output(&holds, 3.0), 6.0);
        // Past both.
        assert_eq!(effective_to_output(&holds, 8.5), 12.5);
        assert_eq!(effective_to_output(&[], 4.0), 4.0);
    }

    /// The whole model, built from JSON the way a real `project-config.json`
    /// arrives: the row order is the source's mount order, multi-lane tracks
    /// contribute one row per used lane with the highest-priority lane first,
    /// and the two locked tracks are always there.
    /// The timeline's keys print for the platform the recording was made
    /// on, as the preview and every export draw them.
    #[test]
    fn timeline_keys_print_for_the_recording_platform() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }],
                "zoomSegments": [],
                "keyboardSegments": [
                    { "id": "k", "start": 0.5, "end": 1.5, "displayText": "⌘C" }
                ]
            },
            "keyboard": { "settings": { "enabled": true, "style": "auto" } }
        }))
        .unwrap();
        let first_key = |platform: cap_project::Platform| {
            let model = TimelineModel::build_for(&config, false, false, Some(&platform));
            match &model.keyboard[0].detail {
                SegmentDetail::Keyboard { keys, .. } => keys[0].label.to_string(),
                _ => unreachable!(),
            }
        };
        assert_eq!(first_key(cap_project::Platform::MacOS), "⌘");
        assert_eq!(first_key(cap_project::Platform::Windows), "Win");
        assert_eq!(first_key(cap_project::Platform::Linux), "Super");
    }

    fn live_drag_config() -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": [
                    { "start": 1.0, "end": 2.0, "amount": 1.5, "mode": "auto" },
                    { "start": 6.0, "end": 7.0, "amount": 1.5, "mode": "auto" }
                ],
                "textSegments": [{ "start": 1.0, "end": 2.0, "track": 0, "content": "a" }],
                "maskSegments": [
                    { "start": 1.0, "end": 2.0, "track": 0, "maskType": "sensitive",
                      "center": {"x": 0.5, "y": 0.5}, "size": {"x": 0.2, "y": 0.2} }
                ],
                "captionSegments": [{ "id": "c", "start": 8.0, "end": 9.5, "text": "hi" }],
                "keyboardSegments": [{ "id": "k", "start": 3.0, "end": 4.0, "displayText": "⌘C" }]
            },
            "keyboard": { "settings": { "enabled": true } }
        }))
        .expect("the fixture parses")
    }

    fn drawn_times(model: &TimelineModel, kind: TrackKind) -> Vec<(f64, f64, u32)> {
        model
            .segments(kind)
            .iter()
            .map(|segment| (segment.start, segment.end, segment.lane))
            .collect()
    }

    #[test]
    fn a_live_drag_patches_the_model_to_what_a_rebuild_draws() {
        let mut config = live_drag_config();
        let mut model = TimelineModel::build(&config, false, false);
        for (kind, index, start, end) in [
            (TrackKind::Zoom, 1, 5.0, 6.5),
            (TrackKind::Mask, 0, 3.0, 4.0),
            (TrackKind::Caption, 0, 8.5, 20.0),
            (TrackKind::Keyboard, 0, 2.5, 3.5),
        ] {
            let timeline = config
                .timeline
                .as_mut()
                .expect("the fixture has a timeline");
            assert!(crate::editor_edits::move_segment(
                timeline, kind, index, start, end
            ));
            assert!(model.patch_segment_times(timeline, kind, index));
            assert_eq!(
                drawn_times(&model, kind),
                drawn_times(&TimelineModel::build(&config, false, false), kind),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_live_drag_rebuilds_when_the_patch_could_miss_a_change() {
        let config = live_drag_config();
        let model = TimelineModel::build(&config, false, false);

        let mut text = config.clone();
        let timeline = text.timeline.as_mut().expect("the fixture has a timeline");
        assert!(crate::editor_edits::move_segment(
            timeline,
            TrackKind::Text,
            0,
            3.0,
            4.0
        ));
        assert!(
            !model
                .clone()
                .patch_segment_times(timeline, TrackKind::Text, 0)
        );

        let mut longer = config.clone();
        let timeline = longer
            .timeline
            .as_mut()
            .expect("the fixture has a timeline");
        assert!(crate::editor_edits::move_segment(
            timeline,
            TrackKind::Mask,
            0,
            9.0,
            12.0
        ));
        assert!(
            !model
                .clone()
                .patch_segment_times(timeline, TrackKind::Mask, 0)
        );

        let mut reordered = config;
        let timeline = reordered
            .timeline
            .as_mut()
            .expect("the fixture has a timeline");
        assert!(crate::editor_edits::set_segment_start(
            timeline,
            TrackKind::Zoom,
            0,
            6.5
        ));
        assert!(
            !model
                .clone()
                .patch_segment_times(timeline, TrackKind::Zoom, 0)
        );
    }

    #[test]
    fn a_live_drag_rebuilds_when_clamping_hides_a_reorder() {
        let mut config = live_drag_config();
        config
            .timeline
            .as_mut()
            .expect("the fixture has a timeline")
            .keyboard_segments = serde_json::from_value(serde_json::json!([
            { "id": "a", "start": 8.0, "end": 11.0, "displayText": "A" },
            { "id": "b", "start": 8.0, "end": 12.0, "displayText": "B" }
        ]))
        .expect("the segments parse");
        let mut model = TimelineModel::build(&config, false, false);
        let timeline = config
            .timeline
            .as_mut()
            .expect("the fixture has a timeline");
        assert!(crate::editor_edits::set_segment_end(
            timeline,
            TrackKind::Keyboard,
            1,
            10.0
        ));
        assert_eq!(timeline.keyboard_segments[0].display_text, "B");
        assert!(!model.patch_segment_times(timeline, TrackKind::Keyboard, 1));
    }

    #[test]
    fn the_row_order_is_the_sources_mount_order() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 20.0 }],
                "zoomSegments": [],
                "textSegments": [
                    { "start": 1.0, "end": 2.0, "track": 0, "content": "a" },
                    { "start": 3.0, "end": 4.0, "track": 2, "content": "b" }
                ],
                "maskSegments": [
                    { "start": 1.0, "end": 2.0, "track": 0, "maskType": "sensitive",
                      "center": {"x": 0.5, "y": 0.5}, "size": {"x": 0.2, "y": 0.2} }
                ],
                "audioSegments": [
                    { "start": 1.0, "end": 2.0, "track": 0, "path": "/tmp/none.mp3" }
                ],
                "captionSegments": [{ "id": "c", "start": 0.0, "end": 1.0, "text": "hi" }],
                "keyboardSegments": [],
                "camera3dSegments": [{ "start": 1.0, "end": 2.0 }],
                "sceneSegments": []
            },
            "keyboard": { "settings": { "enabled": true } }
        }))
        .expect("the fixture parses");

        let model = TimelineModel::build(&config, true, false);
        let rows: Vec<(TrackKind, u32)> =
            model.rows.iter().map(|row| (row.kind, row.lane)).collect();
        assert_eq!(
            rows,
            vec![
                (TrackKind::Clip, 0),
                // Captions: no settings block, but the project has a caption
                // segment, which is the fallback (`ED/context.ts:1414-1416`).
                (TrackKind::Caption, 0),
                (TrackKind::Keyboard, 0),
                (TrackKind::Text, 2),
                (TrackKind::Text, 1),
                (TrackKind::Text, 0),
                (TrackKind::Mask, 0),
                (TrackKind::Audio, 0),
                (TrackKind::Zoom, 0),
                (TrackKind::ThreeD, 0),
                (TrackKind::Scene, 0),
            ]
        );
        assert_eq!(model.track_height(), TRACK_HEIGHT);
        assert_eq!(model.clips.len(), 1);
        assert!((model.total_duration - 20.0).abs() < 1e-9);
    }

    /// Scene needs a camera *and* an unhidden one; 3D only appears when the
    /// project already has a camera3d segment.
    #[test]
    fn the_scene_row_is_gated_on_the_recordings_camera() {
        let base = serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 5.0 }],
                "zoomSegments": []
            }
        });
        let config: ProjectConfiguration = serde_json::from_value(base.clone()).unwrap();

        let with_camera = TimelineModel::build(&config, true, false);
        assert_eq!(
            with_camera.rows.len(),
            3,
            "clip + zoom + scene: {:?}",
            with_camera.rows
        );
        // Two rows means the roomier track height.
        let without_camera = TimelineModel::build(&config, false, false);
        assert_eq!(without_camera.rows.len(), 2);
        assert_eq!(without_camera.track_height(), TRACK_HEIGHT);

        // `project.camera.hide` takes the row away again.
        let mut hidden = base;
        hidden["camera"] = serde_json::json!({ "hide": true });
        let hidden: ProjectConfiguration = serde_json::from_value(hidden).unwrap();
        assert_eq!(TimelineModel::build(&hidden, true, false).rows.len(), 2);
    }

    /// A fullscreen text segment pauses the recording clock, so the clip box
    /// stretches across the inserted time and carries the hold as a band.
    #[test]
    fn a_fullscreen_text_segment_stretches_the_clip_box() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 20.0 }],
                "zoomSegments": [],
                "textSegments": [
                    { "start": 8.0, "end": 11.0, "track": 0, "content": "x", "layout": "fullscreen" }
                ]
            }
        }))
        .unwrap();

        let model = TimelineModel::build(&config, false, false);
        // 20s of footage plus a 3s pause.
        assert!(
            (model.total_duration - 23.0).abs() < 1e-9,
            "{}",
            model.total_duration
        );
        let clip = &model.clips[0];
        assert_eq!((clip.start, clip.end), (0.0, 23.0));
        let SegmentDetail::Clip {
            holds,
            source_duration,
            ..
        } = &clip.detail
        else {
            panic!("not a clip")
        };
        assert_eq!(&holds[..], &[(8.0, 11.0)]);
        // The label still reports the *source* span, not the stretched box.
        assert!((source_duration - 20.0).abs() < 1e-9);
    }

    /// A crossfade overlaps the two clips it joins: the second clip starts
    /// `duration` earlier than its gapless offset, and the timeline is that
    /// much shorter.
    #[test]
    fn a_transition_pulls_the_next_clip_backwards() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 0.6 }],
                "zoomSegments": []
            }
        }))
        .unwrap();

        let model = TimelineModel::build(&config, false, true);
        assert_eq!(model.clip_boundaries, vec![0.0, 9.4]);
        assert!((model.total_duration - 19.4).abs() < 1e-9);
        // More than one recording clip, so the labels are numbered.
        let SegmentDetail::Clip { name, .. } = &model.clips[1].detail else {
            panic!("not a clip")
        };
        assert_eq!(name.as_ref(), "Clip 2");
    }

    #[test]
    fn numbered_clip_labels_match_the_clips_panel() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 4.0 },
                    { "recordingSegment": 2, "timescale": 1.0, "start": 0.0, "end": 4.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 4.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 4.0, "end": 6.0, "name": "Intro" }
                ],
                "zoomSegments": []
            }
        }))
        .unwrap();

        let model = TimelineModel::build(&config, false, true);
        let names: Vec<String> = model
            .clips
            .iter()
            .map(|clip| {
                let SegmentDetail::Clip { name, .. } = &clip.detail else {
                    panic!("not a clip")
                };
                name.to_string()
            })
            .collect();
        assert_eq!(names, ["Clip 1", "Clip 3", "Clip 2", "Intro"]);
        let segments = &config.timeline.as_ref().unwrap().segments;
        for (index, name) in names.iter().enumerate().take(3) {
            assert_eq!(*name, crate::editor_clips::segment_label(segments, index));
        }
    }

    #[test]
    fn muting_a_split_hides_only_its_waveform_and_shows_a_muted_glyph() {
        let mut config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": []
            }
        }))
        .unwrap();
        assert!(crate::editor_edits::split_clip_segment(
            config.timeline.as_mut().unwrap(),
            5.0,
            Some(0),
        ));

        for muted in [true, false] {
            assert!(crate::editor_edits::set_clip_muted(
                config.timeline.as_mut().unwrap(),
                1,
                muted,
            ));
            let model = TimelineModel::build(&config, false, false);
            assert!(model.clips[0].detail.shows_waveform());
            assert_eq!(model.clips[1].detail.shows_waveform(), !muted);
            assert!(matches!(
                model.clips[1].detail,
                SegmentDetail::Clip { muted: value, .. } if value == muted
            ));

            for theme in [Theme::light(), Theme::dark()] {
                let color = TrackKind::Clip.color();
                for (tier, width) in [(LabelTier::Full, 140.0), (LabelTier::Compact, 64.0)] {
                    assert!(label_body(&theme, color, &model.clips[1], tier, width).is_some());
                }
                assert_eq!(
                    label_body(&theme, color, &model.clips[1], LabelTier::Glyph, 24.0).is_some(),
                    muted,
                );
            }
        }
    }

    #[test]
    fn clip_waveform_volumes_stay_independent_after_splitting() {
        let mut config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "timescale": 1.0, "start": 20.0, "end": 30.0, "volume": 0.75 }],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(crate::editor_edits::split_clip_segment(
            timeline,
            5.0,
            Some(0)
        ));
        assert!(crate::editor_edits::set_clip_volume(timeline, 1, 0.25));

        let model = TimelineModel::build(&config, false, false);
        for (clip, expected_start, expected_volume) in
            [(&model.clips[0], 20.0, 0.75), (&model.clips[1], 25.0, 0.25)]
        {
            let SegmentDetail::Clip {
                source_start,
                volume,
                ..
            } = clip.detail
            else {
                panic!("not a clip");
            };
            assert_eq!(source_start, expected_start);
            assert_eq!(volume, expected_volume);
            assert!(clip.detail.shows_waveform());
        }

        for volume in [0.0, 2.0, 1.0] {
            assert!(crate::editor_edits::set_clip_volume(
                config.timeline.as_mut().unwrap(),
                1,
                volume,
            ));
            let model = TimelineModel::build(&config, false, false);
            assert!(model.clips[0].detail.shows_waveform());
            assert_eq!(model.clips[1].detail.shows_waveform(), volume > 0.0);
            assert!(matches!(
                model.clips[0].detail,
                SegmentDetail::Clip { volume: 0.75, .. }
            ));
            assert!(
                matches!(model.clips[1].detail, SegmentDetail::Clip { volume: value, .. } if value == volume)
            );
        }
    }

    #[test]
    fn clip_waveforms_and_mute_indicators_follow_speed_audio_modes() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 2.0, "start": 0.0, "end": 2.0 },
                    { "recordingSegment": 0, "timescale": 2.0, "start": 2.0, "end": 4.0, "speedAudioMode": "maintainPitch" },
                    { "recordingSegment": 0, "timescale": 0.5, "start": 4.0, "end": 6.0, "speedAudioMode": "mute" },
                    { "recordingSegment": 0, "timescale": 0.5, "start": 6.0, "end": 8.0, "speedAudioMode": "matchSpeed" }
                ],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let model = TimelineModel::build(&config, false, false);
        for (clip, expected_muted) in model.clips.iter().zip([true, false, true, false]) {
            assert!(matches!(
                clip.detail,
                SegmentDetail::Clip { muted, .. } if muted == expected_muted
            ));
            assert_eq!(clip.detail.shows_waveform(), !expected_muted);
        }
    }

    #[test]
    fn clip_labels_prefer_custom_names_and_carry_the_cursor_flag() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 2.0, "name": " Intro " },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 4.0, "hideCursor": true }
                ],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let model = TimelineModel::build(&config, false, false);
        let SegmentDetail::Clip {
            name,
            cursor_hidden,
            ..
        } = &model.clips[0].detail
        else {
            panic!("clip");
        };
        assert_eq!(name.as_ref(), "Intro");
        assert!(!cursor_hidden);
        let SegmentDetail::Clip {
            name,
            cursor_hidden,
            ..
        } = &model.clips[1].detail
        else {
            panic!("clip");
        };
        assert_eq!(name.as_ref(), "Clip");
        assert!(cursor_hidden);
    }

    #[test]
    fn hex_colours_parse_in_both_lengths() {
        assert_eq!(parse_hex_color("#ffffff"), Some(gpui::white()));
        assert_eq!(parse_hex_color("#fff"), Some(gpui::white()));
        assert_eq!(parse_hex_color("#000000"), Some(gpui::rgb(0).into()));
        assert_eq!(parse_hex_color("nope"), None);
        assert_eq!(parse_hex_color("#12"), None);
    }

    // -- The zoom track's new-segment ghost ---------------------------------

    /// `newSegmentDetails` (`TL/ZoomTrack.tsx:104-166`), which is both the
    /// hover affordance and where a click places a segment.
    #[test]
    fn the_zoom_ghost_finds_the_gap_under_the_pointer() {
        let zoom = |start: f64, end: f64| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Zoom {
                amount: 1.5,
                automatic: true,
            },
        };
        let model = TimelineModel {
            zoom: vec![zoom(2.0, 5.0), zoom(20.0, 24.0)],
            total_duration: 30.,
            ..TimelineModel::default()
        };
        // 80px at this scale is 1s, so `MIN_NEW_SEGMENT_SECS_WIDTH` wins.
        let secs_per_pixel = 10. / 1000.;
        let min = 1.0;

        // In open water: a `min`-long segment starting at the pointer.
        assert_eq!(
            new_zoom_segment(&model, 10.0, secs_per_pixel),
            Some((10.0, 10.0 + min))
        );
        // Inside an existing segment: nothing.
        assert_eq!(new_zoom_segment(&model, 3.0, secs_per_pixel), None);
        // Exactly on a segment's start is a quirk worth pinning: the
        // inside-test is strict (`previewTime > prev.start`), so it passes,
        // but `next` then resolves to that *same* segment and the
        // available-gap check reads `next.start - prev.end` = -3 < min. The
        // source returns nothing there and so does this.
        assert_eq!(new_zoom_segment(&model, 2.0, secs_per_pixel), None);
        // Within a second of the next segment: the ghost backs up against it
        // instead of overlapping.
        assert_eq!(
            new_zoom_segment(&model, 19.5, secs_per_pixel),
            Some((20.0 - min, 20.0))
        );
        // A gap too small to hold one: nothing.
        let tight = TimelineModel {
            zoom: vec![zoom(2.0, 5.0), zoom(5.4, 8.0)],
            ..model.clone()
        };
        assert_eq!(new_zoom_segment(&tight, 5.2, secs_per_pixel), None);

        // Zoomed in far enough that 80px is more than a second, the pixel
        // floor takes over.
        let wide = new_zoom_segment(&model, 10.0, 60. / 1000.).unwrap();
        assert!((wide.1 - wide.0 - 4.8).abs() < 1e-9, "{wide:?}");
    }

    #[test]
    fn zoom_creation_respects_gap_edges_at_zoomed_out_scales() {
        let model = TimelineModel {
            zoom: vec![Segment {
                start: 20.0,
                end: 24.0,
                lane: 0,
                detail: SegmentDetail::Zoom {
                    amount: 1.5,
                    automatic: true,
                },
            }],
            total_duration: 30.0,
            ..TimelineModel::default()
        };
        assert_eq!(new_zoom_segment(&model, 18.0, 0.05), Some((16.0, 20.0)));
        assert_eq!(new_zoom_segment(&model, 29.5, 0.05), Some((26.0, 30.0)));
    }

    #[test]
    fn zoom_creation_requires_a_full_gap_inside_the_timeline() {
        let model = TimelineModel {
            zoom: vec![Segment {
                start: 2.0,
                end: 8.0,
                lane: 0,
                detail: SegmentDetail::Zoom {
                    amount: 1.5,
                    automatic: true,
                },
            }],
            total_duration: 10.0,
            ..TimelineModel::default()
        };
        assert_eq!(new_zoom_segment(&model, 1.5, 0.05), None);
        assert_eq!(new_zoom_segment(&model, 9.0, 0.05), None);
        assert_eq!(new_zoom_segment(&model, 1.5, 0.025), Some((0.0, 2.0)));
        assert_eq!(new_zoom_segment(&model, 9.0, 0.025), Some((8.0, 10.0)));
        assert_eq!(new_zoom_segment(&model, 10.0, 0.01), None);
        assert_eq!(new_zoom_segment(&model, 11.0, 0.01), None);
        assert_eq!(new_zoom_segment(&model, -0.5, 0.01), None);
        assert_eq!(new_zoom_segment(&model, f64::NAN, 0.01), None);
        let empty = TimelineModel {
            total_duration: 0.5,
            ..TimelineModel::default()
        };
        assert_eq!(new_zoom_segment(&empty, 0.0, 0.01), None);
    }

    #[test]
    fn scene_preview_and_creation_share_non_overlapping_placement() {
        let scene = |start, end| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Scene {
                mode: SceneMode::CameraOnly,
            },
        };
        let model = TimelineModel {
            scene: vec![scene(2.0, 5.0), scene(8.0, 11.0)],
            total_duration: 20.0,
            ..TimelineModel::default()
        };
        assert_eq!(new_scene_segment(&model, 0.0), Some((0.0, 2.0)));
        assert_eq!(new_scene_segment(&model, 5.0), Some((5.0, 8.0)));
        assert_eq!(new_scene_segment(&model, 7.5), Some((7.5, 8.0)));
        assert_eq!(new_scene_segment(&model, 11.0), Some((11.0, 14.0)));
        assert_eq!(new_scene_segment(&model, 19.0), Some((19.0, 20.0)));
        for time in [2.0, 4.9, 7.6, 8.0, 19.6, 20.0] {
            assert_eq!(new_scene_segment(&model, time), None, "{time}");
        }
        let mut reordered = model.clone();
        reordered.scene.reverse();
        assert_eq!(new_scene_segment(&reordered, 0.0), Some((0.0, 2.0)));
        assert_eq!(new_scene_segment(&reordered, 5.0), Some((5.0, 8.0)));
    }

    #[test]
    fn scene_placement_requires_a_finite_half_second_of_recording() {
        let mut model = TimelineModel {
            total_duration: 0.5,
            ..TimelineModel::default()
        };
        assert_eq!(new_scene_segment(&model, 0.0), Some((0.0, 0.5)));
        for time in [-1.0, 0.1, f64::NAN, f64::INFINITY] {
            assert_eq!(new_scene_segment(&model, time), None);
        }
        for duration in [0.0, 0.49, f64::NAN, f64::INFINITY] {
            model.total_duration = duration;
            assert_eq!(new_scene_segment(&model, 0.0), None);
        }
    }

    // -- Waveforms ----------------------------------------------------------

    #[test]
    fn waveform_height_combines_clip_volume_and_track_gain() {
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.), px(0.)),
            size: gpui::size(px(200.), px(44.)),
        };
        let mut peaks = vec![-60.; 220];
        peaks[200..].fill(-30.);
        let peaks = Arc::new(peaks);
        let geometry = |scale| WaveformGeometry {
            peaks: peaks.clone(),
            range: (0., 2.),
            target_samples: 400,
            holds: Vec::new(),
            source_start: 20.,
            timescale: 1.,
            origin: gpui::point(px(0.), px(26.)),
            size: gpui::size(px(200.), px(18.)),
            scale,
            clip_bounds: bounds,
        };
        for volume in [0.25, 0.5, 1.0, 2.0] {
            for gain in [-15., 0.] {
                let scale = gain_to_scale(gain) * volume;
                let path = waveform_path(&geometry(scale)).unwrap();
                let top = path
                    .vertices
                    .iter()
                    .filter(|vertex| {
                        let x = f32::from(vertex.xy_position.x);
                        (20.0..180.0).contains(&x)
                    })
                    .map(|vertex| f32::from(vertex.xy_position.y))
                    .fold(f32::INFINITY, f32::min);
                let expected_top = 44. - 9. * scale as f32;
                assert!((top - expected_top).abs() < 0.01, "{top} != {expected_top}");
            }
        }
        assert!(waveform_path(&geometry(0.)).is_none());
    }

    #[test]
    fn gain_scales_the_waveform_and_mutes_below_thirty_db() {
        assert_eq!(gain_to_scale(0.), 1.);
        assert_eq!(gain_to_scale(-15.), 0.5);
        assert_eq!(gain_to_scale(-30.), 0.);
        assert_eq!(gain_to_scale(-60.), 0.);
        assert_eq!(gain_to_scale(f64::NAN), 1.);
    }

    #[test]
    fn peak_amplitude_maps_dbfs_onto_the_minus_sixty_floor() {
        let peaks = [0.0f32, -30.0, -60.0, -90.0];
        // Index is `floor(time * 10)`.
        assert_eq!(waveform_amplitude(&peaks, Some(0.0)), 1.0);
        assert_eq!(waveform_amplitude(&peaks, Some(0.1)), 0.5);
        assert_eq!(waveform_amplitude(&peaks, Some(0.2)), 0.0);
        // Below the floor clamps rather than going negative.
        assert_eq!(waveform_amplitude(&peaks, Some(0.3)), 0.0);
        // Past the end of the table is silence, not a panic.
        assert_eq!(waveform_amplitude(&peaks, Some(99.0)), 0.0);
        // Inside a hold the mixer renders silence, so the curve drops to zero.
        assert_eq!(waveform_amplitude(&peaks, None), 0.0);
    }

    #[test]
    fn peak_extraction_is_one_value_per_hundred_milliseconds() {
        // Two chunks of full-scale mono at the crate's own sample rate.
        let samples = vec![1.0f32; AUDIO_SAMPLE_RATE / 5];
        let peaks = waveform_peaks(&[&samples], 1);
        assert_eq!(peaks.len(), 2);
        // 20 * log10(1.0) = 0 dBFS.
        assert!(peaks.iter().all(|value| value.abs() < 1e-4), "{peaks:?}");

        // Stereo halves the chunk count for the same sample buffer: the chunk
        // is `CHUNK_SIZE * channels` wide.
        assert_eq!(waveform_peaks(&[&samples], 2).len(), 1);

        // Digital silence is pinned to -60 rather than -inf.
        let silent = vec![0.0f32; AUDIO_SAMPLE_RATE / 10];
        assert_eq!(waveform_peaks(&[&silent], 1), vec![-60.0]);

        // An empty track is an empty table, not a panic.
        assert!(waveform_peaks(&[], 1).is_empty());
    }

    fn waveform_vertices(path: &gpui::Path<Pixels>) -> Vec<(f32, f32)> {
        path.vertices
            .iter()
            .map(|vertex| {
                (
                    f32::from(vertex.xy_position.x),
                    f32::from(vertex.xy_position.y),
                )
            })
            .collect()
    }

    fn speech_like_peaks(len: usize, period: f32) -> Arc<Vec<f32>> {
        Arc::new(
            (0..len)
                .map(|i| -40. + 30. * ((i as f32 / period).sin().abs()))
                .collect(),
        )
    }

    fn waveform_geometry(peaks: Arc<Vec<f32>>) -> WaveformGeometry {
        WaveformGeometry {
            peaks,
            range: (0., 20.),
            target_samples: 400,
            holds: Vec::new(),
            source_start: 5.,
            timescale: 1.,
            origin: gpui::point(px(10.), px(26.)),
            size: gpui::size(px(300.), px(18.)),
            scale: 0.8,
            clip_bounds: gpui::Bounds {
                origin: gpui::point(px(10.), px(0.)),
                size: gpui::size(px(300.), px(44.)),
            },
        }
    }

    #[test]
    fn waveform_path_retimes_trimmed_source_around_holds() {
        let mut peaks = vec![-60.; 200];
        peaks[140..160].fill(-6.);
        let peaks = Arc::new(peaks);
        for timescale in [0.25, 0.5, 2.0, 8.0] {
            for holds in [vec![], vec![(1. / timescale, 1. / timescale + 1.)]] {
                let held = if holds.is_empty() { 0. } else { 1. };
                let duration = 8. / timescale + held;
                for range in [(0., duration), (duration / 4., duration * 0.9)] {
                    let path = waveform_path(&WaveformGeometry {
                        peaks: peaks.clone(),
                        range,
                        target_samples: 1200,
                        holds: holds.clone(),
                        source_start: 10.,
                        timescale,
                        origin: gpui::point(px(0.), px(26.)),
                        size: gpui::size(px(600.), px(18.)),
                        scale: 1.,
                        clip_bounds: gpui::Bounds {
                            origin: gpui::point(px(0.), px(0.)),
                            size: gpui::size(px(600.), px(44.)),
                        },
                    })
                    .unwrap();
                    let (first, last) = path
                        .vertices
                        .iter()
                        .filter(|vertex| f32::from(vertex.xy_position.y) < 43. - SEGMENT_RADIUS)
                        .map(|vertex| {
                            range.0
                                + f64::from(f32::from(vertex.xy_position.x)) / 600.
                                    * (range.1 - range.0)
                        })
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(first, last), time| {
                            (first.min(time), last.max(time))
                        });
                    let expected_start = 4. / timescale + held;
                    let expected_end = 6. / timescale + held;
                    assert!(
                        (first - expected_start).abs() < 0.2 / timescale,
                        "{timescale}x, {holds:?}, {range:?}: first {first}, expected {expected_start}"
                    );
                    assert!(
                        (last - expected_end).abs() < 0.2 / timescale,
                        "{timescale}x, {holds:?}, {range:?}: last {last}, expected {expected_end}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_retimed_waveform_does_not_read_past_the_trim_end() {
        let mut peaks = vec![-60.; 200];
        peaks[103..105].fill(0.);
        let geometry = WaveformGeometry {
            range: (0., 0.025),
            source_start: 10.,
            timescale: 8.,
            ..waveform_geometry(Arc::new(peaks))
        };
        let path = waveform_path(&geometry).unwrap();
        let silent = waveform_path(&WaveformGeometry {
            peaks: Arc::new(vec![-60.; 200]),
            ..geometry
        })
        .unwrap();
        assert_eq!(waveform_vertices(&path), waveform_vertices(&silent));
    }

    #[test]
    fn the_waveform_window_always_covers_the_visible_slice() {
        let duration = 120.;
        let zoom = 20.;
        let mut start = 0.;
        while start + zoom <= duration {
            let visible = (start, start + zoom);
            let window = waveform_window(visible, zoom, duration);
            assert!(
                window.0 <= visible.0 && window.1 >= visible.1,
                "{window:?} {visible:?}"
            );
            assert!(window.1 - window.0 <= zoom * 1.5 + 1e-9);
            start += 0.37;
        }
    }

    #[test]
    fn a_fully_visible_segment_covers_exactly_its_visible_slice() {
        assert_eq!(waveform_window((0., 8.), 30., 8.), (0., 8.));
        assert_eq!(waveform_window((0., 30.), 30., 30.), (0., 30.));
    }

    #[test]
    fn scrolling_reuses_the_window_for_a_quarter_viewport() {
        let zoom = 20.;
        let duration = 600.;
        let mut windows = std::collections::HashSet::new();
        // 60 s of follow-mode playback at 60 fps.
        for frame in 0..3600 {
            let start = 100. + frame as f64 / 60.;
            let window = waveform_window((start, start + zoom), zoom, duration);
            windows.insert((window.0.to_bits(), window.1.to_bits()));
        }
        assert!(windows.len() <= 13, "{} distinct windows", windows.len());
    }

    #[test]
    fn a_translated_relative_path_matches_one_built_in_place() {
        let peaks = speech_like_peaks(400, 7.);
        let offset = gpui::point(px(250.5), px(312.25));
        let relative = waveform_geometry(peaks.clone());
        let path = waveform_path(&relative).unwrap();
        let moved = translated_path(path.clone(), offset);
        for (before, after) in path.vertices.iter().zip(&moved.vertices) {
            assert_eq!(after.xy_position, before.xy_position + offset);
        }
        assert_eq!(moved.bounds.origin, path.bounds.origin + offset);
        assert_eq!(moved.bounds.size, path.bounds.size);

        // Building at the absolute position gives the same shape; the
        // tessellator's triangle order can differ with float rounding, so the
        // comparison is on the vertex count and the bounds.
        let absolute = WaveformGeometry {
            origin: relative.origin + offset,
            clip_bounds: gpui::Bounds {
                origin: relative.clip_bounds.origin + offset,
                size: relative.clip_bounds.size,
            },
            ..relative.clone()
        };
        let built = waveform_path(&absolute).unwrap();
        assert_eq!(built.vertices.len(), moved.vertices.len());
        let close = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 0.01;
        assert!(close(built.bounds.origin.x, moved.bounds.origin.x));
        assert!(close(built.bounds.origin.y, moved.bounds.origin.y));
        assert!(close(built.bounds.size.width, moved.bounds.size.width));
        assert!(close(built.bounds.size.height, moved.bounds.size.height));
    }

    #[test]
    fn follow_mode_paths_are_built_once_per_window() {
        let paths = WaveformPaths::default();
        let slot = (0, WaveformTrack::Mic);
        let peaks = speech_like_peaks(2000, 9.);
        let zoom = 20.;
        let segment = (12., 190.);
        let full_width = 190. * 60.;
        let canvas = (px(44.), px(full_width as f32), px(44.), px(18.));
        for frame in 0..600 {
            let position = 40. + frame as f64 / 60.;
            let layout = waveform_layout((position, zoom), segment, full_width, canvas).unwrap();
            let geometry = WaveformGeometry {
                range: layout.range,
                target_samples: layout.samples,
                origin: layout.origin,
                size: layout.size,
                clip_bounds: layout.clip_bounds,
                ..waveform_geometry(peaks.clone())
            };
            paths.get_or_build(slot, geometry).unwrap();
        }
        let stats = paths.stats();
        assert!(stats.builds <= 3, "{stats:?}");
        assert_eq!(stats.builds + stats.hits, 600);
    }

    #[test]
    fn retimed_waveforms_stay_in_place_across_scrolled_windows() {
        // A 2x clip from source 10 s with a 1 s hold at output 2..3 s: the
        // loud source 30..32 s lands at segment-local output 11..12 s.
        let mut peaks = vec![-60.; 600];
        peaks[300..320].fill(-6.);
        let peaks = Arc::new(peaks);
        let zoom = 6.;
        let segment = (12., 21.);
        let full_width = 21. * 60.;
        let canvas = (px(44.), px(full_width as f32), px(44.), px(18.));
        let offset = gpui::point(px(100.), px(50.));
        for visible_start in [6.5, 8., 9.5] {
            let layout = waveform_layout(
                (segment.0 + visible_start, zoom),
                segment,
                full_width,
                canvas,
            )
            .unwrap();
            assert!(layout.range.0 > 0. && layout.range.0 < visible_start);
            let path = waveform_path(&WaveformGeometry {
                peaks: peaks.clone(),
                range: layout.range,
                target_samples: layout.samples,
                holds: vec![(2., 3.)],
                source_start: 10.,
                timescale: 2.,
                origin: layout.origin,
                size: layout.size,
                scale: 1.,
                clip_bounds: layout.clip_bounds,
            })
            .unwrap();
            let path = translated_path(path, offset);
            let (first, last) = path
                .vertices
                .iter()
                .filter(|vertex| f32::from(vertex.xy_position.y) < 59.)
                .map(|vertex| f64::from(f32::from(vertex.xy_position.x) - 100.) / 60.)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(first, last), time| {
                    (first.min(time), last.max(time))
                });
            assert!(
                (first - 11.).abs() < 0.1,
                "{visible_start}: {layout:?} first {first}"
            );
            assert!(
                (last - 12.).abs() < 0.1,
                "{visible_start}: {layout:?} last {last}"
            );
        }
    }

    fn imported_audio(silent_secs: usize, loud_secs: usize) -> cap_audio::AudioData {
        let mut samples = vec![0.0_f32; silent_secs * AUDIO_SAMPLE_RATE * 2];
        samples.resize((silent_secs + loud_secs) * AUDIO_SAMPLE_RATE * 2, 0.5);
        cap_audio::AudioData::from_samples(samples, 2)
    }

    #[test]
    fn an_imported_waveform_follows_the_segments_trim() {
        let waveform = ImportedWaveform::from_audio(&imported_audio(5, 1));
        assert_eq!(waveform.peaks.len(), 60);
        assert!(waveform.covers((0, 6 * AUDIO_SAMPLE_RATE)));

        let untrimmed = waveform.source_origin(0.);
        assert_eq!(
            waveform_amplitude(&waveform.peaks, Some(untrimmed + 0.5)),
            0.
        );
        assert!(waveform_amplitude(&waveform.peaks, Some(untrimmed + 5.5)) > 0.8);

        let trimmed = waveform.source_origin(5.);
        assert!(waveform_amplitude(&waveform.peaks, Some(trimmed + 0.5)) > 0.8);
        assert_eq!(waveform_amplitude(&waveform.peaks, Some(trimmed + 1.5)), 0.);
    }

    #[test]
    fn disabled_full_length_clip_draws_both_excerpts_without_decoding_the_gap() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [], "zoomSegments": [],
                "audioSegments": [
                    {"path":"music", "start":0, "end":15},
                    {"path":"music", "start":15, "end":30, "trimStart":3585},
                    {"path":"music", "start":0, "end":3600, "enabled":false},
                    {"path":"other", "start":0, "end":3600, "enabled":false}
                ]
            }
        }))
        .unwrap();
        let ranges = cap_editor::music_track_ranges(&project);
        assert_eq!(ranges.len(), 1);
        let rate = AUDIO_SAMPLE_RATE;
        assert_eq!(
            ranges["music"],
            [(0, 15 * rate), (3585 * rate, 3600 * rate)]
        );
        let windows = ranges["music"]
            .iter()
            .map(|&(source_start, source_end)| ImportedWaveform {
                peaks: Arc::new(vec![-3.; 150]),
                source_start,
                source_end,
            })
            .collect::<Vec<_>>();
        let disabled = &project.timeline.as_ref().unwrap().audio_segments[2];
        let sources = ImportedWaveform::sources(
            &windows,
            2,
            disabled.trim_start,
            disabled.end - disabled.start,
            1.,
        );
        assert_eq!(sources.len(), 2);
        assert_ne!(sources[0].slot, sources[1].slot);
        let amplitude = |time: f64| {
            sources
                .iter()
                .map(|source| waveform_amplitude(&source.peaks, Some(source.source_start + time)))
                .sum::<f64>()
        };
        assert!(amplitude(1.) > 0.8);
        assert_eq!(amplitude(1800.), 0.);
        assert!(amplitude(3599.) > 0.8);
    }

    #[test]
    fn disjoint_waveforms_select_the_trimmed_window_and_skip_gaps() {
        let windows = [0, 5].map(|second| ImportedWaveform {
            peaks: Arc::new(vec![-3.; 10]),
            source_start: second * AUDIO_SAMPLE_RATE,
            source_end: (second + 1) * AUDIO_SAMPLE_RATE,
        });
        assert!(ImportedWaveform::overlapping(&windows, 1., 0.5).is_empty());
        assert!(ImportedWaveform::overlapping(&windows, 4.5, 0.5).is_empty());
        for trim in [4.5, 5., 5.25] {
            let visible = ImportedWaveform::overlapping(&windows, trim, 1.);
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].source_origin(trim), trim - 5.);
        }
    }

    #[test]
    fn a_range_decoded_waveform_is_indexed_from_its_first_decoded_frame() {
        let loud = ImportedWaveform::from_audio(&imported_audio(0, 1));
        let waveform = ImportedWaveform {
            peaks: loud.peaks,
            source_start: 5 * AUDIO_SAMPLE_RATE,
            source_end: 6 * AUDIO_SAMPLE_RATE,
        };
        let origin = waveform.source_origin(5.);
        assert!(waveform_amplitude(&waveform.peaks, Some(origin + 0.05)) > 0.8);
        assert!(waveform_amplitude(&waveform.peaks, Some(origin + 0.95)) > 0.8);
        assert_eq!(waveform_amplitude(&waveform.peaks, Some(origin + 1.05)), 0.);
        assert_eq!(waveform_amplitude(&waveform.peaks, Some(origin - 0.05)), 0.);

        assert!(waveform.covers((5 * AUDIO_SAMPLE_RATE, 6 * AUDIO_SAMPLE_RATE)));
        assert!(!waveform.covers((4 * AUDIO_SAMPLE_RATE, 6 * AUDIO_SAMPLE_RATE)));
        assert!(!waveform.covers((5 * AUDIO_SAMPLE_RATE, 7 * AUDIO_SAMPLE_RATE)));
    }

    #[test]
    fn audio_segments_carry_the_source_mapping_their_waveform_reads() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 20.0 }],
                "zoomSegments": [],
                "audioSegments": [
                    { "start": 2.0, "end": 6.0, "track": 0, "path": "audio/song.mp3",
                      "trimStart": 1.5, "volumeDb": -6.0 }
                ]
            }
        }))
        .expect("the fixture parses");
        let model = TimelineModel::build(&config, false, false);
        let SegmentDetail::Audio {
            path,
            trim_start,
            volume_db,
            ..
        } = &model.audio[0].detail
        else {
            panic!("{:?}", model.audio[0].detail);
        };
        assert_eq!(path.as_ref(), "audio/song.mp3");
        assert_eq!(*trim_start, 1.5);
        assert_eq!(*volume_db, -6.);
    }

    #[test]
    fn imported_and_clip_waveforms_cache_in_separate_slots() {
        let canvas = (px(44.), px(600.), px(44.), px(18.));
        let layout = waveform_layout((0., 20.), (0., 10.), 600., canvas).unwrap();
        let geometry = |peaks: Arc<Vec<f32>>| WaveformGeometry {
            peaks,
            range: layout.range,
            target_samples: layout.samples,
            holds: Vec::new(),
            source_start: 0.,
            timescale: 1.,
            origin: layout.origin,
            size: layout.size,
            scale: 1.,
            clip_bounds: layout.clip_bounds,
        };
        let clip = Arc::new(vec![-12.0_f32; 100]);
        let imported = ImportedWaveform::from_audio(&imported_audio(5, 5)).peaks;
        let paths = WaveformPaths::default();
        for _ in 0..3 {
            paths
                .get_or_build((0, WaveformTrack::Mic), geometry(clip.clone()))
                .unwrap();
            paths
                .get_or_build((0, WaveformTrack::Imported(0)), geometry(imported.clone()))
                .unwrap();
        }
        let stats = paths.stats();
        assert_eq!((stats.builds, stats.hits), (2, 4));
    }

    #[test]
    fn an_off_screen_segment_has_no_waveform_layout() {
        let canvas = (px(44.), px(600.), px(44.), px(18.));
        assert!(waveform_layout((0., 20.), (30., 10.), 600., canvas).is_none());
        assert!(waveform_layout((50., 20.), (30., 10.), 600., canvas).is_none());
    }

    #[test]
    fn the_wider_window_keeps_the_on_screen_sample_density_at_the_cap() {
        for (window, viewport) in [(15_000., 10_000.), (4_500., 3_000.), (900., 600.)] {
            let samples = waveform_window_sample_count(window, viewport);
            let window_density = samples as f64 / window;
            let visible_density = waveform_sample_count(viewport) as f64 / viewport;
            assert!(
                (window_density - visible_density).abs() < 1e-3,
                "{window} {viewport}: {window_density} vs {visible_density}"
            );
        }
        assert_eq!(waveform_window_sample_count(300., 600.), 600);
        assert_eq!(waveform_window_sample_count(300., 0.), 600);
    }

    #[test]
    fn cached_waveform_matches_an_uncached_build_after_every_input_change() {
        let paths = WaveformPaths::default();
        let slot = (0, WaveformTrack::Mic);
        let base = waveform_geometry(speech_like_peaks(300, 7.));
        let first = paths.get_or_build(slot, base.clone()).unwrap();
        let again = paths.get_or_build(slot, base.clone()).unwrap();
        assert_eq!(waveform_vertices(&first), waveform_vertices(&again));
        assert_eq!(paths.stats().builds, 1);
        assert_eq!(paths.stats().hits, 1);

        let same_contents_new_table = Arc::new((*base.peaks).clone());
        let mutations: Vec<(&str, WaveformGeometry)> = vec![
            (
                "range",
                WaveformGeometry {
                    range: (2., 20.),
                    ..base.clone()
                },
            ),
            (
                "samples",
                WaveformGeometry {
                    target_samples: 200,
                    ..base.clone()
                },
            ),
            (
                "hold added",
                WaveformGeometry {
                    holds: vec![(4., 6.)],
                    ..base.clone()
                },
            ),
            (
                "speed",
                WaveformGeometry {
                    timescale: 2.,
                    ..base.clone()
                },
            ),
            (
                "source start",
                WaveformGeometry {
                    source_start: 6.,
                    ..base.clone()
                },
            ),
            (
                "origin",
                WaveformGeometry {
                    origin: gpui::point(px(12.), px(26.)),
                    ..base.clone()
                },
            ),
            (
                "size",
                WaveformGeometry {
                    size: gpui::size(px(280.), px(18.)),
                    ..base.clone()
                },
            ),
            (
                "scale",
                WaveformGeometry {
                    scale: 0.4,
                    ..base.clone()
                },
            ),
            (
                "clip bounds",
                WaveformGeometry {
                    clip_bounds: gpui::Bounds {
                        origin: gpui::point(px(10.), px(0.)),
                        size: gpui::size(px(40.), px(44.)),
                    },
                    ..base.clone()
                },
            ),
            (
                "new table, new contents",
                WaveformGeometry {
                    peaks: speech_like_peaks(300, 3.),
                    ..base.clone()
                },
            ),
        ];
        for (label, mutated) in mutations {
            let paths = WaveformPaths::default();
            paths.get_or_build(slot, base.clone()).unwrap();
            let cached = paths.get_or_build(slot, mutated.clone()).unwrap();
            let uncached = waveform_path(&mutated).unwrap();
            assert_eq!(
                waveform_vertices(&cached),
                waveform_vertices(&uncached),
                "{label}"
            );
            assert_eq!(paths.stats().builds, 2, "{label} must rebuild");
            assert_ne!(
                waveform_vertices(&cached),
                waveform_vertices(&first),
                "{label} must change the mesh"
            );
        }

        let paths = WaveformPaths::default();
        paths.get_or_build(slot, base.clone()).unwrap();
        let rebuilt = paths
            .get_or_build(
                slot,
                WaveformGeometry {
                    peaks: same_contents_new_table,
                    ..base
                },
            )
            .unwrap();
        assert_eq!(waveform_vertices(&rebuilt), waveform_vertices(&first));
        assert_eq!(paths.stats().builds, 2);
    }

    #[test]
    fn split_segments_from_one_recording_clip_keep_their_own_paths() {
        let paths = WaveformPaths::default();
        let peaks = speech_like_peaks(300, 7.);
        let first_half = WaveformGeometry {
            range: (0., 10.),
            ..waveform_geometry(peaks.clone())
        };
        let second_half = WaveformGeometry {
            source_start: 15.,
            origin: gpui::point(px(320.), px(26.)),
            ..waveform_geometry(peaks)
        };
        for _ in 0..4 {
            let a = paths
                .get_or_build((0, WaveformTrack::Mic), first_half.clone())
                .unwrap();
            let b = paths
                .get_or_build((1, WaveformTrack::Mic), second_half.clone())
                .unwrap();
            assert_eq!(
                waveform_vertices(&a),
                waveform_vertices(&waveform_path(&first_half).unwrap())
            );
            assert_eq!(
                waveform_vertices(&b),
                waveform_vertices(&waveform_path(&second_half).unwrap())
            );
        }
        assert_eq!(paths.stats().builds, 2);
        assert_eq!(paths.stats().hits, 6);
    }

    #[test]
    fn waveform_cache_keeps_only_paths_painted_last_frame() {
        let paths = WaveformPaths::default();
        let geometry = waveform_geometry(speech_like_peaks(300, 7.));
        for index in 0..4 {
            paths
                .get_or_build((index, WaveformTrack::Mic), geometry.clone())
                .unwrap();
            paths
                .get_or_build((index, WaveformTrack::System), geometry.clone())
                .unwrap();
        }
        paths.sweep();
        paths
            .get_or_build((1, WaveformTrack::Mic), geometry.clone())
            .unwrap();
        paths.sweep();
        let stats = paths.stats();
        assert_eq!((stats.builds, stats.hits), (8, 1));

        paths
            .get_or_build((1, WaveformTrack::Mic), geometry.clone())
            .unwrap();
        paths
            .get_or_build((0, WaveformTrack::Mic), geometry)
            .unwrap();
        let stats = paths.stats();
        assert_eq!((stats.builds, stats.hits), (9, 2));
    }

    #[test]
    fn waveform_mesh_stays_inside_real_clip_corners() {
        for width in [4., 16., 100., 10_000.] {
            let bounds = gpui::Bounds {
                origin: gpui::point(px(50.), px(30.)),
                size: gpui::size(px(width), px(44.)),
            };
            for (start, end) in [(0., 10.), (0., 5.), (5., 10.), (2., 8.)] {
                for gain in [0.1, 0.5, 1., 2.] {
                    let x = start / 10. * width as f64;
                    let span = (end - start) / 10. * width as f64;
                    let path = waveform_path(&WaveformGeometry {
                        peaks: Arc::new(vec![-6.; 200]),
                        range: (start, end),
                        target_samples: 200,
                        holds: Vec::new(),
                        source_start: 0.,
                        timescale: 1.,
                        origin: gpui::point(px(50. + x as f32), px(56.)),
                        size: gpui::size(px(span as f32), px(18.)),
                        scale: gain,
                        clip_bounds: bounds,
                    })
                    .unwrap();
                    assert!(!path.vertices.is_empty());
                    for vertex in &path.vertices {
                        let local_x = f32::from(vertex.xy_position.x) as f64 - 50.;
                        let y = f32::from(vertex.xy_position.y) as f64;
                        assert!(
                            local_x >= -0.001 && local_x <= width as f64 + 0.001,
                            "x {local_x}, width {width}"
                        );
                        let bottom = 74.
                            - rounded_corner_inset(
                                local_x,
                                width as f64,
                                (width as f64 / 2.).min(8.),
                            );
                        assert!(
                            y <= bottom + 0.05,
                            "x {local_x}, y {y}, bottom {bottom}, width {width}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_waveform_sample_count_is_two_per_pixel_up_to_the_cap() {
        assert_eq!(waveform_sample_count(100.), 200);
        assert_eq!(waveform_sample_count(10_000.), MAX_WAVEFORM_SAMPLES);
        assert_eq!(waveform_sample_count(0.), 0);
    }

    // -- The minimap --------------------------------------------------------

    #[test]
    fn the_minimap_chip_never_shrinks_below_its_floor() {
        let (_, chip) = minimap_chip(
            Transform {
                zoom: 1.,
                position: 0.,
            },
            3600.,
            1000.,
        );
        assert_eq!(chip, MINIMAP_MIN_CHIP_WIDTH);
    }

    #[test]
    fn minimap_drag_moves_the_viewport_and_clamps_outside_the_track() {
        let mut transform = Transform {
            zoom: 20.,
            position: 20.,
        };
        let drag = MinimapDrag::begin(400., 100., 1000., 100., &mut transform).unwrap();
        assert_eq!(drag.kind, MinimapDragKind::Move);
        assert_eq!(
            drag.update(600., 100.),
            Transform {
                zoom: 20.,
                position: 40.
            }
        );
        assert_eq!(drag.update(-1000., 100.).position, 0.);
        assert_eq!(drag.update(3000., 100.).position, 84.);
    }

    #[test]
    fn minimap_track_click_centers_then_drags_from_the_new_position() {
        let mut transform = Transform {
            zoom: 20.,
            position: 0.,
        };
        let drag = MinimapDrag::begin(850., 100., 1000., 100., &mut transform).unwrap();
        assert_eq!(drag.kind, MinimapDragKind::Move);
        assert_eq!(transform.position, 65.);
        assert_eq!(drag.update(950., 100.).position, 75.);
    }

    #[test]
    fn minimap_resize_keeps_the_opposite_edge_fixed() {
        let mut transform = Transform {
            zoom: 20.,
            position: 20.,
        };
        let left = MinimapDrag::begin(301., 100., 1000., 100., &mut transform).unwrap();
        assert_eq!(left.kind, MinimapDragKind::Left);
        let resized = left.update(251., 100.);
        assert_eq!(
            resized,
            Transform {
                zoom: 25.,
                position: 15.
            }
        );
        assert_eq!(resized.position + resized.zoom, 40.);
        let right = MinimapDrag::begin(499., 100., 1000., 100., &mut transform).unwrap();
        assert_eq!(right.kind, MinimapDragKind::Right);
        assert_eq!(
            right.update(599., 100.),
            Transform {
                zoom: 30.,
                position: 20.
            }
        );
        assert_eq!(
            right.update(0., 100.),
            Transform {
                zoom: MAX_ZOOM_IN,
                position: 20.
            }
        );
    }

    #[test]
    fn minimap_drag_uses_the_chip_floor_without_dividing_by_zero() {
        let mut transform = Transform {
            zoom: 3.,
            position: 0.,
        };
        let drag = MinimapDrag::begin(10., 0., 1000., 3600., &mut transform).unwrap();
        assert_eq!(drag.kind, MinimapDragKind::Move);
        assert!((drag.update(990., 3600.).position - 3597.).abs() < 1e-9);
        assert!(MinimapDrag::begin(10., 0., 0., 3600., &mut transform).is_none());
        assert!(MinimapDrag::begin(10., 0., 1000., 3., &mut transform).is_none());
    }
}

#[cfg(test)]
mod style_image_tests {
    use super::*;

    #[test]
    fn timeline_rows_follow_the_saved_overlay_order() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "overlayOrder": [
                {"kind": "mask", "track": 0},
                {"kind": "image", "track": 0},
                {"kind": "text", "track": 0}
            ],
            "timeline": {
                "segments": [{"start": 0, "end": 20, "timescale": 1}],
                "zoomSegments": [],
                "textSegments": [{"start": 1, "end": 5, "track": 0, "content": "Text"}],
                "imageSegments": [{"start": 1, "end": 5, "track": 0, "path": "image.png"}],
                "maskSegments": [{
                    "start": 1,
                    "end": 5,
                    "track": 0,
                    "maskType": "sensitive",
                    "center": {"x": 0.5, "y": 0.5},
                    "size": {"x": 0.2, "y": 0.2}
                }]
            }
        }))
        .unwrap();
        let model = TimelineModel::build(&project, false, false);
        let overlays = model
            .rows
            .iter()
            .filter(|row| row.kind.overlay_track(row.lane).is_some())
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(
            overlays,
            [
                TrackRow {
                    kind: TrackKind::Mask,
                    lane: 0
                },
                TrackRow {
                    kind: TrackKind::Image,
                    lane: 0
                },
                TrackRow {
                    kind: TrackKind::Text,
                    lane: 0
                }
            ]
        );
    }

    #[test]
    fn shape_lanes_build_rows_and_segments_in_the_overlay_stack() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{"start": 0, "end": 20, "timescale": 1}],
                "zoomSegments": [],
                "textSegments": [{"start": 0.0, "end": 2.0}],
                "shapeSegments": [
                    {"start": 1.0, "end": 3.0, "kind": "badge", "fill": true, "fillColor": "#00FF00"},
                    {"start": 2.0, "end": 4.0, "track": 1, "kind": "rectangle", "enabled": false}
                ]
            }
        }))
        .unwrap();
        let model = TimelineModel::build(&project, false, false);
        let lanes = TrackLanes::from_project(&project, false);
        assert_eq!(lanes.shape, 2);
        assert!(lanes.is_active(TrackKind::Shape));
        assert_eq!(lanes.count(TrackKind::Shape), 2);
        let overlays = model
            .rows
            .iter()
            .filter(|row| row.kind.overlay_track(row.lane).is_some())
            .map(|row| (row.kind, row.lane))
            .collect::<Vec<_>>();
        assert_eq!(
            overlays,
            [
                (TrackKind::Text, 0),
                (TrackKind::Shape, 1),
                (TrackKind::Shape, 0)
            ]
        );
        let shapes = model.segments(TrackKind::Shape);
        assert_eq!(shapes.len(), 2);
        assert!(matches!(
            shapes[0].detail,
            SegmentDetail::Shape {
                kind: ShapeKind::Badge,
                enabled: true,
                ..
            }
        ));
        assert!(matches!(
            shapes[1].detail,
            SegmentDetail::Shape { enabled: false, .. }
        ));
        assert!(TrackKind::Shape.supports_multiple());
        assert!(ADD_TRACK_OPTIONS.contains(&TrackKind::Shape));
    }

    #[test]
    fn style_image_scene_availability_uses_source_camera_and_stable_style_requirement() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "camera":{"hide":true}, "timeline":{"zoomSegments":[],"segments":[{"start":0,"end":20,"timescale":1}],
            "styleSegments":[{"start":3,"end":5,"overrides":{"camera":{"hide":false}}}]}
        }))
        .unwrap();
        assert!(scene_available(&project, true));
        assert!(!scene_available(&project, false));
        assert!(TrackLanes::from_project(&project, true).scene);
        assert!(
            TimelineModel::build(&project, true, false)
                .rows
                .iter()
                .any(|row| row.kind == TrackKind::Scene)
        );
        project.timeline.as_mut().unwrap().style_segments[0].enabled = false;
        assert!(!scene_available(&project, true));
        project.timeline.as_mut().unwrap().scene_segments.push(
            serde_json::from_value(serde_json::json!({"start":1,"end":3,"mode":"cameraOnly"}))
                .unwrap(),
        );
        assert!(scene_available(&project, true));
        assert!(!scene_available(&project, false));
    }
}

pub(crate) fn preparing_frontier_offset(
    playable_until: f64,
    view: TimelineView,
    width: f32,
) -> f32 {
    if !playable_until.is_finite() || !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    let seconds_per_pixel = view.transform.secs_per_pixel(width);
    if !seconds_per_pixel.is_finite() || seconds_per_pixel <= 0.0 {
        return 0.0;
    }
    ((playable_until - view.transform.position) / seconds_per_pixel).clamp(0.0, f64::from(width))
        as f32
}

pub(crate) fn render_preparing_timeline(
    theme: &Theme,
    model: &TimelineModel,
    view: TimelineView,
    viewport_width: f32,
    progress: Option<&cap_editor::PreparingEditorProgress>,
    saving_percent: Option<u8>,
) -> AnyElement {
    let known_duration = progress.and_then(|progress| progress.total_duration);
    let playable_until = progress.map_or(0.0, |progress| progress.playable_until);
    let content_width = content_width(viewport_width);
    let frontier = preparing_frontier_offset(playable_until, view, content_width);
    let mut rows = div()
        .flex()
        .flex_col()
        .gap(px(TRACK_ROW_GAP))
        .w_full()
        .pr(px(SCROLL_BODY_PADDING_RIGHT));
    if known_duration.is_some() {
        for row in &model.rows {
            rows = rows.child(render_row(
                theme,
                model,
                *row,
                view,
                viewport_width,
                SegmentUi::default(),
            ));
        }
    } else {
        rows = rows.child(
            div()
                .flex()
                .flex_row()
                .h(px(TRACK_HEIGHT))
                .rounded(px(TRACK_BAND_RADIUS))
                .bg(Hsla::from(theme.editor.ctl))
                .child(
                    div()
                        .w(px(TRACK_GUTTER))
                        .flex_none()
                        .flex()
                        .items_center()
                        .pl(px(10.))
                        .text_size(px(12.))
                        .child(tr::editor::timeline::track::clip()),
                )
                .child(
                    div()
                        .flex_1()
                        .m(px(8.))
                        .rounded(px(6.))
                        .bg(Hsla::from(theme.editor.ctl_hover)),
                ),
        );
    }
    let mut veil = theme.editor.window;
    veil.a = 0.88;
    let mut edge = theme.editor.window;
    edge.a = 0.35;
    let mut clear = theme.editor.window;
    clear.a = 0.0;
    div()
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .relative()
        .overflow_hidden()
        .pt(px(TIMELINE_TOP_PADDING))
        .px(px(TIMELINE_PADDING))
        .pb(px(TIMELINE_BOTTOM_PADDING))
        .gap(px(TIMELINE_HEADER_GAP))
        .child(
            div()
                .relative()
                .h(px(TIMELINE_HEADER_HEIGHT))
                .flex_none()
                .children(known_duration.map(|_| render_ruler(theme, view, viewport_width)))
                .child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .bottom_0()
                        .text_size(px(12.))
                        .text_color(Hsla::from(theme.editor.text_3))
                        .child(match saving_percent {
                            Some(percent) => tr::editor::timeline::saving(percent),
                            None => tr::editor::timeline::title().to_string(),
                        }),
                ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(rows)
                .children((frontier < content_width).then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(TRACK_GUTTER + frontier))
                        .right_0()
                        .bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(edge, 0.),
                            gpui::linear_color_stop(veil, 1.),
                        ))
                        .child(div().absolute().left_0().top_0().bottom_0().w(px(20.)).bg(
                            gpui::linear_gradient(
                                90.,
                                gpui::linear_color_stop(clear, 0.),
                                gpui::linear_color_stop(veil, 1.),
                            ),
                        ))
                })),
        )
        .child(render_playhead(
            theme,
            playhead_offset(view, content_width),
            0.65,
        ))
        .into_any_element()
}

#[cfg(test)]
mod preparing_frontier_tests {
    use super::*;

    #[test]
    fn confirmed_boundary_stays_inside_visible_timeline() {
        let mut view = TimelineView::default();
        view.transform.zoom = 20.0;
        view.transform.position = 10.0;
        assert_eq!(preparing_frontier_offset(5.0, view, 400.0), 0.0);
        assert_eq!(preparing_frontier_offset(20.0, view, 400.0), 200.0);
        assert_eq!(preparing_frontier_offset(35.0, view, 400.0), 400.0);
        assert_eq!(preparing_frontier_offset(f64::NAN, view, 400.0), 0.0);
        assert_eq!(preparing_frontier_offset(20.0, view, 0.0), 0.0);
    }
}
