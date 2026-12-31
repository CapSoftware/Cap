//! The in-canvas move control for the screen recording:
//! `routes/editor/CanvasElementsOverlay.tsx`'s `display` element, and the
//! `snapping.ts` geometry it drags against.
//!
//! # What it writes
//!
//! `background.displayPosition` -- the **normalised centre** of the display
//! card in output-frame space (`configuration.rs:352-355`). `None` keeps the
//! display centred; a value is a fraction of the output frame, so `0.5, 0.5`
//! is dead centre and `0.25, 0.5` is a quarter of the way in from the left.
//! `cap-rendering` turns it back into a pixel offset as
//! `(position.clamp(0,1) - 0.5) * output_size` and adds it to the layout's
//! own offset (`rendering/src/lib.rs:2952-2969`), which is why the display can
//! overhang an edge but can never leave the frame.
//!
//! # The drag mapping, exactly
//!
//! The box tracks the rect the renderer reported for the latest frame
//! (`FrameLayout::display`, output-frame pixels), normalised against
//! `output_size`. A drag then reads (`CanvasElementsOverlay.tsx:596-637`):
//!
//! ```text
//! raw.x  = rect.x + (mouse.x - down.x) / canvas_width      // canvas px -> 0..1
//! raw.y  = rect.y + (mouse.y - down.y) / canvas_height
//! dx, dy = snapMovingRect(raw, targets, 7/canvas_width, 7/canvas_height)   // unless Shift
//! x      = clamp(raw.x + dx, -raw.w / 2, 1 - raw.w / 2)     // the DISPLAY clamp:
//! y      = clamp(raw.y + dy, -raw.h / 2, 1 - raw.h / 2)     // half of it may hang out
//! centre = (x + raw.w / 2, y + raw.h / 2)
//! ```
//!
//! `canvas_width` / `canvas_height` are the **letterboxed frame size on
//! screen**, not the player pane -- `size()` in `Player.tsx:590-601`, which is
//! [`crate::editor_window::letterbox`].
//!
//! # History
//!
//! One entry per drag: `projectHistory.pause()` on mouse-down and the returned
//! `resumeHistory()` on mouse-up (`:284-320`), the same bracket the sidebar's
//! sliders take. A press that never moved 2px writes nothing at all, so a
//! plain click on the display cannot convert a centred layout into a manual
//! one.

use std::cell::Cell;
use std::rc::Rc;

use crate::i18n::tr;
use crate::{editor_timeline::TrackKind, editor_window::EditorWindow};
use cap_project::{CameraXPosition, CameraYPosition, OverlayTrackKind, SceneMode, XY};
use cap_rendering::FrameLayout;
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, FontWeight, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

/// `NormRect` (`snapping.ts:6`): normalised against the output frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// `SNAP_PX` (`snapping.ts:35`) -- the magnetic radius, in CSS pixels.
pub const SNAP_PX: f64 = 7.;

/// `clamp` (`CanvasElementsOverlay.tsx:36-37`). Note the inverted-range arm:
/// when the element is wider than the frame the two bounds cross, and the
/// source centres it rather than picking an end.
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if min > max {
        (min + max) / 2.
    } else {
        value.max(min).min(max)
    }
}

/// `normRect` (`:39-49`).
pub fn norm_rect(bounds: [f32; 4], layout: &FrameLayout) -> NormRect {
    let width = f64::from(layout.output_size[0]).max(1.);
    let height = f64::from(layout.output_size[1]).max(1.);
    NormRect {
        x: f64::from(bounds[0]) / width,
        y: f64::from(bounds[1]) / height,
        w: f64::from(bounds[2] - bounds[0]) / width,
        h: f64::from(bounds[3] - bounds[1]) / height,
    }
}

/// `classicMargin` (`:53-56`): the renderer's stock 50px-at-1080p camera
/// inset, exposed as snap lines.
pub fn classic_margin(layout: &FrameLayout) -> (f64, f64) {
    let width = f64::from(layout.output_size[0]).max(1.);
    let height = f64::from(layout.output_size[1]).max(1.);
    let pad = 50. * (height / 1080.);
    (pad / width, pad / height)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapLineKind {
    FrameEdge,
    FrameCenter,
    Margin,
    ElementEdge,
    ElementCenter,
    Third,
}

impl SnapLineKind {
    fn is_center(self) -> bool {
        matches!(self, Self::FrameCenter | Self::ElementCenter)
    }
}

/// `SnapLine` (`snapping.ts:16-23`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapLine {
    pub pos: f64,
    pub kind: SnapLineKind,
    /// The source rect's extent along the *other* axis, so a guide can be
    /// drawn spanning both aligned elements. `None` = a full-frame line.
    pub reference: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapTargets {
    pub v: Vec<SnapLine>,
    pub h: Vec<SnapLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuideAxis {
    V,
    H,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGuide {
    pub axis: GuideAxis,
    pub pos: f64,
    pub start: f64,
    pub end: f64,
    pub kind: SnapLineKind,
}

/// `buildSnapTargets` (`snapping.ts:37-79`).
pub fn build_snap_targets(others: &[NormRect], margin: Option<(f64, f64)>) -> SnapTargets {
    let frame = |pos: f64, kind: SnapLineKind| SnapLine {
        pos,
        kind,
        reference: None,
    };
    let mut v = vec![
        frame(0., SnapLineKind::FrameEdge),
        frame(1., SnapLineKind::FrameEdge),
        frame(0.5, SnapLineKind::FrameCenter),
    ];
    let mut h = v.clone();

    if let Some((mx, my)) = margin {
        v.push(frame(mx, SnapLineKind::Margin));
        v.push(frame(1. - mx, SnapLineKind::Margin));
        h.push(frame(my, SnapLineKind::Margin));
        h.push(frame(1. - my, SnapLineKind::Margin));
    }

    for rect in others {
        let ref_v = Some((rect.y, rect.y + rect.h));
        let ref_h = Some((rect.x, rect.x + rect.w));
        v.push(SnapLine {
            pos: rect.x,
            kind: SnapLineKind::ElementEdge,
            reference: ref_v,
        });
        v.push(SnapLine {
            pos: rect.x + rect.w / 2.,
            kind: SnapLineKind::ElementCenter,
            reference: ref_v,
        });
        v.push(SnapLine {
            pos: rect.x + rect.w,
            kind: SnapLineKind::ElementEdge,
            reference: ref_v,
        });
        h.push(SnapLine {
            pos: rect.y,
            kind: SnapLineKind::ElementEdge,
            reference: ref_h,
        });
        h.push(SnapLine {
            pos: rect.y + rect.h / 2.,
            kind: SnapLineKind::ElementCenter,
            reference: ref_h,
        });
        h.push(SnapLine {
            pos: rect.y + rect.h,
            kind: SnapLineKind::ElementEdge,
            reference: ref_h,
        });
    }

    SnapTargets { v, h }
}

/// `snapAxis` (`snapping.ts:83-106`). Centre lines carry a `threshold * 0.15`
/// cost bias so they win ties against edges.
pub(crate) fn snap_axis(
    anchors: &[f64],
    lines: &[SnapLine],
    threshold: f64,
) -> Option<(f64, SnapLine)> {
    let mut best: Option<(f64, SnapLine)> = None;
    let mut best_cost = f64::INFINITY;
    for line in lines {
        let bias = if line.kind.is_center() {
            threshold * 0.15
        } else {
            0.
        };
        for anchor in anchors {
            let delta = line.pos - anchor;
            if delta.abs() > threshold {
                continue;
            }
            let cost = delta.abs() - bias;
            if cost < best_cost {
                best_cost = cost;
                best = Some((delta, *line));
            }
        }
    }
    best
}

/// `guideFor` (`snapping.ts:108-125`).
pub(crate) fn guide_for(axis: GuideAxis, line: SnapLine, moving: NormRect) -> SnapGuide {
    let Some((ref_start, ref_end)) = line.reference else {
        return SnapGuide {
            axis,
            pos: line.pos,
            start: 0.,
            end: 1.,
            kind: line.kind,
        };
    };
    let (moving_start, moving_end) = match axis {
        GuideAxis::V => (moving.y, moving.y + moving.h),
        GuideAxis::H => (moving.x, moving.x + moving.w),
    };
    SnapGuide {
        axis,
        pos: line.pos,
        start: ref_start.min(moving_start),
        end: ref_end.max(moving_end),
        kind: line.kind,
    }
}

/// `snapMovingRect` (`snapping.ts:132-160`): the rect's three x-anchors and
/// three y-anchors are tested independently.
pub fn snap_moving_rect(
    rect: NormRect,
    targets: &SnapTargets,
    threshold_x: f64,
    threshold_y: f64,
) -> (f64, f64, Vec<SnapGuide>) {
    let sx = snap_axis(
        &[rect.x, rect.x + rect.w / 2., rect.x + rect.w],
        &targets.v,
        threshold_x,
    );
    let sy = snap_axis(
        &[rect.y, rect.y + rect.h / 2., rect.y + rect.h],
        &targets.h,
        threshold_y,
    );

    let dx = sx.map_or(0., |(delta, _)| delta);
    let dy = sy.map_or(0., |(delta, _)| delta);
    let snapped = NormRect {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    };

    let mut guides = Vec::new();
    if let Some((_, line)) = sx {
        guides.push(guide_for(GuideAxis::V, line, snapped));
    }
    if let Some((_, line)) = sy {
        guides.push(guide_for(GuideAxis::H, line, snapped));
    }
    (dx, dy, guides)
}

fn overlay_drag_center(
    rect: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    targets: &SnapTargets,
    shift: bool,
) -> (XY<f64>, Vec<SnapGuide>) {
    let raw = NormRect {
        x: rect.x + delta.0 / canvas.0.max(1.),
        y: rect.y + delta.1 / canvas.1.max(1.),
        ..rect
    };
    let (dx, dy, guides) = if shift {
        (0., 0., Vec::new())
    } else {
        snap_moving_rect(raw, targets, 7. / canvas.0.max(1.), 7. / canvas.1.max(1.))
    };
    (
        XY {
            x: (raw.x + dx + raw.w / 2.).clamp(0., 1.),
            y: (raw.y + dy + raw.h / 2.).clamp(0., 1.),
        },
        guides,
    )
}

fn overlay_resize_rect(
    start: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    dir_x: i8,
    dir_y: i8,
    targets: &SnapTargets,
    shift: bool,
) -> (NormRect, Vec<SnapGuide>) {
    let ndx = delta.0 / canvas.0.max(1.);
    let ndy = delta.1 / canvas.1.max(1.);
    let mut w = start.w;
    let mut h = start.h;
    let mut cx = start.x + start.w / 2.;
    let mut cy = start.y + start.h / 2.;
    if dir_x != 0 {
        w = (start.w + ndx * f64::from(dir_x)).max(0.01);
        cx = start.x + start.w / 2. + ndx / 2.;
    }
    if dir_y != 0 {
        h = (start.h + ndy * f64::from(dir_y)).max(0.01);
        cy = start.y + start.h / 2. + ndy / 2.;
    }
    let rect = NormRect {
        x: (cx - w / 2.).clamp(0., 1.),
        y: (cy - h / 2.).clamp(0., 1.),
        w,
        h,
    };
    let guides = if shift {
        Vec::new()
    } else {
        snap_moving_rect(rect, targets, 7. / canvas.0.max(1.), 7. / canvas.1.max(1.)).2
    };
    (rect, guides)
}

fn overlay_nudge_center(rect: NormRect, direction: (f64, f64), shift: bool) -> XY<f64> {
    let step = if shift { 0.05 } else { 0.01 };
    XY {
        x: (rect.x + rect.w / 2. + direction.0 * step).clamp(0., 1.),
        y: (rect.y + rect.h / 2. + direction.1 * step).clamp(0., 1.),
    }
}

fn overlay_rect_from_center_size(segment: &cap_project::MaskSegment) -> Option<NormRect> {
    Some(NormRect {
        x: segment.center.x - segment.size.x / 2.,
        y: segment.center.y - segment.size.y / 2.,
        w: segment.size.x,
        h: segment.size.y,
    })
}

/// The whole move mapping, pure, so a scripted drag can be predicted.
///
/// `canvas` is the letterboxed frame size on screen; `delta` is the pointer's
/// travel in those same pixels.
pub fn display_drag_center(
    rect: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    targets: &SnapTargets,
    shift: bool,
) -> (XY<f64>, Vec<SnapGuide>) {
    let raw = NormRect {
        x: rect.x + delta.0 / canvas.0.max(1.),
        y: rect.y + delta.1 / canvas.1.max(1.),
        ..rect
    };
    let (dx, dy, guides) = if shift {
        (0., 0., Vec::new())
    } else {
        snap_moving_rect(
            raw,
            targets,
            SNAP_PX / canvas.0.max(1.),
            SNAP_PX / canvas.1.max(1.),
        )
    };
    // The display's centre may go anywhere in-frame, so it can overhang the
    // edges (revealing background) but never be dragged fully out of view.
    let x = clamp(raw.x + dx, -raw.w / 2., 1. - raw.w / 2.);
    let y = clamp(raw.y + dy, -raw.h / 2., 1. - raw.h / 2.);
    (XY::new(x + raw.w / 2., y + raw.h / 2.), guides)
}

/// The arrow-key nudge (`:563-720`): 1px, or 10 with Shift, in canvas pixels,
/// with the same clamp the drag uses and no snapping.
pub fn display_nudge_center(
    rect: NormRect,
    canvas: (f64, f64),
    direction: (f64, f64),
    shift: bool,
) -> XY<f64> {
    let step = if shift { 10. } else { 1. };
    let x = clamp(
        rect.x + (direction.0 * step) / canvas.0.max(1.),
        -rect.w / 2.,
        1. - rect.w / 2.,
    );
    let y = clamp(
        rect.y + (direction.1 * step) / canvas.1.max(1.),
        -rect.h / 2.,
        1. - rect.h / 2.,
    );
    XY::new(x + rect.w / 2., y + rect.h / 2.)
}

/// The caption safe area: the renderer's own 5% caption margin, applied to
/// both axes.
pub const CAPTION_SAFE_MARGIN: f64 = 0.05;

pub fn caption_snap_targets(others: &[NormRect]) -> SnapTargets {
    let mut targets = build_snap_targets(others, Some((CAPTION_SAFE_MARGIN, CAPTION_SAFE_MARGIN)));
    for pos in [1. / 3., 2. / 3.] {
        let line = SnapLine {
            pos,
            kind: SnapLineKind::Third,
            reference: None,
        };
        targets.v.push(line);
        targets.h.push(line);
    }
    targets
}

/// The caption box the renderer draws for a manual `center` and a box of
/// `size`, both normalised: centred on the point, then pushed back inside the
/// frame (`caption_box_origin` in `cap-rendering`).
pub fn caption_rest_rect(center: (f64, f64), size: (f64, f64)) -> NormRect {
    let (w, h) = size;
    NormRect {
        x: (center.0 - w / 2.).clamp(0., (1. - w).max(0.)),
        y: (center.1 - h / 2.).clamp(0., (1. - h).max(0.)),
        w,
        h,
    }
}

/// A caption drag keeps the whole box in the frame, the clamp the renderer
/// applies, so the stored centre is always the one drawn.
pub fn caption_drag_center(
    rect: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    targets: &SnapTargets,
    shift: bool,
) -> (XY<f64>, Vec<SnapGuide>) {
    camera_drag_center(rect, canvas, delta, targets, shift)
}

pub fn caption_nudge_center(
    rect: NormRect,
    canvas: (f64, f64),
    direction: (f64, f64),
    shift: bool,
) -> XY<f64> {
    camera_nudge_center(rect, canvas, direction, shift)
}

/// The caption font size a corner drag asks for: the box grows about its
/// centre, so the pointer's travel counts twice, and the size scales with the
/// average of the two sides' growth. A box pinned to the left or right margin
/// (`edge_pinned`) grows sideways from that edge only, so there the travel
/// counts once across. `start_px` is the box in canvas pixels.
pub fn caption_resize_size(
    start_size: u32,
    start_px: (f64, f64),
    delta: (f64, f64),
    dir: (i8, i8),
    edge_pinned: bool,
) -> u32 {
    let (w, h) = (start_px.0.max(1.), start_px.1.max(1.));
    let across = if edge_pinned { 1. } else { 2. };
    let grow_w = (w + across * f64::from(dir.0) * delta.0) / w;
    let grow_h = (h + 2. * f64::from(dir.1) * delta.1) / h;
    let factor = ((grow_w + grow_h) / 2.).max(0.05);
    (f64::from(start_size) * factor)
        .round()
        .clamp(CAPTION_SIZE_RANGE.0, CAPTION_SIZE_RANGE.1) as u32
}

/// Switches the caption on screen at `time` to Manual placement, centred on
/// `drawn`: the setting, and the caption's own override when it has a
/// preset one, since the renderer reads the override first. Returns whether
/// anything changed.
pub fn switch_captions_to_manual(
    project: &mut cap_project::ProjectConfiguration,
    time: f64,
    drawn: NormRect,
) -> bool {
    let mut changed = false;
    // A caption that has ended is still on screen while it fades out.
    let on_screen = project
        .captions
        .as_ref()
        .zip(project.timeline.as_ref())
        .and_then(|(captions, timeline)| {
            cap_rendering::drawn_caption_id(captions, &timeline.caption_segments, time)
        });
    if let Some(timeline) = project.timeline.as_mut() {
        for segment in timeline.caption_segments.iter_mut().filter(|segment| {
            (segment.start <= time && time < segment.end)
                || on_screen.as_deref() == Some(segment.id.as_str())
        }) {
            if segment
                .position_override
                .as_deref()
                .is_some_and(|position| position != "manual")
            {
                segment.position_override = Some("manual".into());
                changed = true;
            }
        }
    }
    if let Some(captions) = project.captions.as_mut()
        && (captions.settings.position != "manual" || changed)
    {
        captions.settings.position = "manual".into();
        captions.settings.manual_position = Some(XY::new(
            (drawn.x + drawn.w / 2.) as f32,
            (drawn.y + drawn.h / 2.) as f32,
        ));
        changed = true;
    }
    changed
}

/// The caption size slider's range, which a canvas resize keeps to.
pub const CAPTION_SIZE_RANGE: (f64, f64) = (12., 100.);

/// Where Manual placement centres the captions when no position is stored:
/// the bottom-centre spot the renderer falls back to.
pub const CAPTION_DEFAULT_CENTER: (f64, f64) = (0.5, 0.85);

/// The caption box to hit-test on the canvas, in every placement, so the
/// caption can be hovered, moved and resized like a text. The size is the
/// renderer's. A manual caption's position comes from the stored centre so a
/// drag never waits on a frame; a preset caption sits where it is drawn until
/// a drag moves it to Manual.
pub fn caption_canvas_rect(
    layout: &FrameLayout,
    manual_position: Option<XY<f32>>,
) -> Option<NormRect> {
    let caption = layout.caption?;
    let drawn = norm_rect(caption.bounds, layout);
    if drawn.w <= 0. || drawn.h <= 0. {
        return None;
    }
    if !caption.is_manual() {
        return Some(drawn);
    }
    let center = manual_position.map_or(CAPTION_DEFAULT_CENTER, |position| {
        (f64::from(position.x), f64::from(position.y))
    });
    Some(caption_rest_rect(center, (drawn.w, drawn.h)))
}

// ---------------------------------------------------------------------------
// The live drag
// ---------------------------------------------------------------------------

/// The letterboxed frame and the preview container it sits in, both in
/// window space. Written from the preview canvas's paint closure; gpui has
/// no `getBoundingClientRect`.
#[derive(Clone, Copy, Debug)]
pub struct PlayerFrame {
    pub container: Bounds<Pixels>,
    pub frame: Bounds<Pixels>,
}

pub type CanvasRect = Rc<Cell<Option<PlayerFrame>>>;

/// `editorState.canvasSelection` (`CanvasElementsOverlay.tsx:252`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasSelection {
    Display,
    Camera,
    Mask(usize),
    Text(usize),
    Image(usize),
    Captions,
    Shape(usize),
}

impl CanvasSelection {
    fn label(self) -> SharedString {
        match self {
            Self::Display => tr::editor::canvas::screen().into(),
            Self::Camera => tr::editor::canvas::camera().into(),
            Self::Mask(_) => tr::editor::canvas::mask().into(),
            Self::Text(_) => tr::editor::canvas::text_item().into(),
            Self::Image(_) => tr::editor::canvas::image().into(),
            Self::Captions => tr::editor::canvas::captions().into(),
            Self::Shape(_) => tr::editor::canvas::shape().into(),
        }
    }

    fn element_id(self) -> SharedString {
        match self {
            Self::Display => "canvas-display".into(),
            Self::Camera => "canvas-camera".into(),
            Self::Mask(index) => format!("canvas-mask-{index}").into(),
            Self::Text(index) => format!("canvas-text-{index}").into(),
            Self::Image(index) => format!("canvas-image-{index}").into(),
            Self::Captions => "canvas-captions".into(),
            Self::Shape(index) => format!("canvas-shape-{index}").into(),
        }
    }

    fn timeline_selection(self) -> Option<(TrackKind, usize)> {
        match self {
            Self::Mask(index) => Some((TrackKind::Mask, index)),
            Self::Text(index) => Some((TrackKind::Text, index)),
            Self::Image(index) => Some((TrackKind::Image, index)),
            Self::Shape(index) => Some((TrackKind::Shape, index)),
            _ => None,
        }
    }
}

pub struct CanvasResize {
    pub dir_x: i8,
    pub dir_y: i8,
    pub output_width: f64,
    pub output_height: f64,
    pub camera_manual: Option<XY<f64>>,
    pub camera_x: CameraXPosition,
    pub camera_y: CameraYPosition,
    pub max_width: f64,
    pub padding_scale: f64,
    /// Set when the display pads evenly, which the proportional
    /// `max_width` / `padding_scale` model cannot express.
    pub even: Option<EvenResize>,
    /// The caption font size when a caption resize began.
    pub caption_size: u32,
}

pub struct CanvasDrag {
    pub element: CanvasSelection,
    /// The rect the press started from, normalised.
    pub start: NormRect,
    pub targets: SnapTargets,
    pub down: Point<Pixels>,
    /// `state.moved` -- whether the 2px threshold has been crossed.
    pub moved: bool,
    pub resize: Option<CanvasResize>,
}

impl EditorWindow {
    /// `overlayVisible()` (`:238`): only while paused, and only once the
    /// renderer has reported a layout.
    pub(crate) fn canvas_overlay_visible(&self) -> bool {
        !self.playing && self.frame_layout.is_some() && self.crop.is_none()
    }

    fn scene_mode_at(&self, time: f64) -> SceneMode {
        self.project
            .timeline
            .as_ref()
            .and_then(|timeline| {
                timeline
                    .scene_segments
                    .iter()
                    .find(|segment| time >= segment.start && time < segment.end)
                    .map(|segment| segment.mode)
            })
            .unwrap_or(SceneMode::Default)
    }

    fn pane_scene(&self) -> bool {
        matches!(
            self.scene_mode_at(self.preview_or_playhead()),
            SceneMode::SplitScreen | SceneMode::Floating
        )
    }

    pub(crate) fn show_display(&self) -> bool {
        self.canvas_overlay_visible()
            && !self.pane_scene()
            && !matches!(
                self.scene_mode_at(self.preview_or_playhead()),
                SceneMode::CameraOnly
            )
            && !self.blank_canvas_at(self.preview_or_playhead())
    }

    fn blank_canvas_at(&self, time: f64) -> bool {
        let Some(instance) = &self.instance else {
            return false;
        };
        let meta = &instance.render_constants.meta;
        let clips = &self.timeline.clips;
        clips
            .get(clips.partition_point(|clip| clip.end <= time))
            .or_else(|| clips.last())
            .is_some_and(|clip| {
                matches!(
                    clip.detail,
                    crate::editor_timeline::SegmentDetail::Clip {
                        recording_clip,
                        ..
                    } if meta.segment_hides_display(recording_clip as usize)
                )
            })
    }

    fn show_camera(&self) -> bool {
        self.canvas_overlay_visible() && !self.pane_scene() && self.camera_rect().is_some()
    }

    fn caption_rect(&self) -> Option<NormRect> {
        let layout = self.frame_layout.as_ref()?;
        let captions = self.project.captions.as_ref()?;
        caption_canvas_rect(layout, captions.settings.manual_position)
    }

    fn show_captions(&self) -> bool {
        self.canvas_overlay_visible() && self.caption_rect().is_some()
    }

    /// `displayDraggable()` (`:249`): the rendered display rect is
    /// zoom-transformed while a zoom segment is active, but a drag writes
    /// base-layout config, so it is locked rather than mismatched.
    pub(crate) fn display_draggable(&self) -> bool {
        self.active_zoom_index().is_none()
    }

    fn camera_resizable(&self) -> bool {
        self.active_zoom_index().is_none()
    }

    fn active_zoom_index(&self) -> Option<usize> {
        let t = self.preview_or_playhead();
        self.project
            .timeline
            .as_ref()?
            .zoom_segments
            .iter()
            .position(|segment| t >= segment.start && t < segment.end)
    }

    /// `displayRect()` (`:224-229`): the optimistic rect while dragging, the
    /// renderer's own otherwise.
    pub(crate) fn display_rect(&self) -> Option<NormRect> {
        if let Some(rect) = self.canvas_drag_rect {
            return Some(rect);
        }
        let layout = self.frame_layout.as_ref()?;
        Some(norm_rect(layout.display, layout))
    }

    fn camera_rect(&self) -> Option<NormRect> {
        if let Some(rect) = self.canvas_drag_camera_rect {
            return Some(rect);
        }
        let layout = self.frame_layout.as_ref()?;
        Some(norm_rect(layout.camera?, layout))
    }

    /// `useCanvasSnapTargets()` (`:70-129`): every other visible element's
    /// edges and centres, the frame's own, and the classic camera margin.
    pub(crate) fn canvas_snap_targets(&self, exclude: CanvasSelection) -> SnapTargets {
        self.canvas_snap_targets_moving(exclude, &[])
    }

    pub(crate) fn canvas_snap_targets_moving(
        &self,
        exclude: CanvasSelection,
        moving_shapes: &[usize],
    ) -> SnapTargets {
        let mut rects: Vec<NormRect> = Vec::new();
        let Some(layout) = self.frame_layout.as_ref() else {
            return build_snap_targets(&rects, None);
        };
        if exclude != CanvasSelection::Display {
            rects.push(norm_rect(layout.display, layout));
        }
        if let Some(camera) = layout.camera
            && exclude != CanvasSelection::Camera
        {
            rects.push(norm_rect(camera, layout));
        }
        let t = self.preview_or_playhead();
        if let Some(timeline) = self.project.timeline.as_ref() {
            for (index, segment) in timeline.image_segments.iter().enumerate() {
                if exclude == CanvasSelection::Image(index)
                    || !segment.is_active_at(t)
                    || segment.opacity <= 0.
                {
                    continue;
                }
                if let Some(rect) = self.element_rect(CanvasSelection::Image(index)) {
                    rects.push(image_axis_bounds(
                        rect,
                        (
                            f64::from(layout.output_size[0]),
                            f64::from(layout.output_size[1]),
                        ),
                        f64::from(segment.rotation),
                    ));
                }
            }
            for (index, segment) in timeline.text_segments.iter().enumerate() {
                if exclude == CanvasSelection::Text(index) {
                    continue;
                }
                if !(t >= segment.start && t < segment.end && segment.enabled) {
                    continue;
                }
                let center = segment.center;
                let size = segment.size;
                rects.push(NormRect {
                    x: center.x - size.x / 2.,
                    y: center.y - size.y / 2.,
                    w: size.x,
                    h: size.y,
                });
            }
            for index in self.visible_shape_order(t) {
                if exclude == CanvasSelection::Shape(index) || moving_shapes.contains(&index) {
                    continue;
                }
                if let Some(segment) = timeline.shape_segments.get(index) {
                    rects.push(crate::editor_shapes::shape_bounds(segment));
                }
            }
            for (index, segment) in timeline.mask_segments.iter().enumerate() {
                if exclude == CanvasSelection::Mask(index) {
                    continue;
                }
                if !(t >= segment.start && t < segment.end) {
                    continue;
                }
                rects.push(NormRect {
                    x: segment.center.x - segment.size.x / 2.,
                    y: segment.center.y - segment.size.y / 2.,
                    w: segment.size.x,
                    h: segment.size.y,
                });
            }
        }
        if exclude == CanvasSelection::Captions {
            return caption_snap_targets(&rects);
        }
        let wants_margin = matches!(exclude, CanvasSelection::Display | CanvasSelection::Camera);
        build_snap_targets(&rects, wants_margin.then(|| classic_margin(layout)))
    }

    /// The letterboxed frame rect on screen, in window space.
    pub(crate) fn canvas_bounds(&self) -> Option<Bounds<Pixels>> {
        self.player_frame_rect.get().map(|player| player.frame)
    }

    fn begin_canvas_move(
        &mut self,
        element: CanvasSelection,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((kind, index)) = element.timeline_selection() {
            self.canvas_selection = Some(element);
            self.set_selection(
                Some(crate::editor_edits::Selection::single(kind, index)),
                cx,
            );
        } else if self.canvas_selection != Some(element) {
            if self.selected_style_index().is_none() {
                self.set_selection(None, cx);
            }
            self.canvas_selection = Some(element);
        }
        let draggable = match element {
            CanvasSelection::Display => self.display_draggable(),
            CanvasSelection::Camera
            | CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Captions => true,
            CanvasSelection::Shape(_) => true,
        };
        if !draggable {
            cx.notify();
            return;
        }
        let Some(rect) = self.element_rect(element) else {
            return;
        };
        self.shape_drag_up(window, cx);
        self.history.pause();
        self.canvas_drag = Some(CanvasDrag {
            element,
            start: rect,
            targets: self.canvas_snap_targets(element),
            down: event.position,
            moved: false,
            resize: None,
        });
        cx.notify();
        window.refresh();
    }

    fn begin_canvas_resize(
        &mut self,
        element: CanvasSelection,
        dir_x: i8,
        dir_y: i8,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resizable = match element {
            CanvasSelection::Display => self.display_draggable(),
            CanvasSelection::Camera => self.camera_resizable(),
            CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Shape(_)
            | CanvasSelection::Captions => true,
        };
        if !resizable {
            return;
        }
        if let Some((kind, index)) = element.timeline_selection() {
            self.canvas_selection = Some(element);
            self.set_selection(
                Some(crate::editor_edits::Selection::single(kind, index)),
                cx,
            );
        } else if self.canvas_selection != Some(element) {
            if self.selected_style_index().is_none() {
                self.set_selection(None, cx);
            }
            self.canvas_selection = Some(element);
        }
        let Some(rect) = self.element_rect(element) else {
            return;
        };
        let Some(layout) = self.frame_layout else {
            return;
        };
        let effective = self
            .project
            .style_at(self.preview_or_playhead())
            .into_owned();
        let (max_width, padding_scale) =
            display_resize_scales(rect, &layout, effective.aspect_ratio.is_some());
        // A style segment's padding is laid out inside the base project's
        // canvas, which keeps its size while the segment's padding changes.
        let fixed_canvas = self
            .canvas_style_target(crate::editor_sidebar::StyleGroup::Background)
            .is_some();
        let even =
            (effective.background.padding_mode == cap_project::PaddingMode::Even).then(|| {
                EvenResize::new(
                    rect,
                    &layout,
                    effective.aspect_ratio.is_some(),
                    fixed_canvas,
                    cap_rendering::frame_chrome::chrome_insets(
                        cap_project::FrameConfiguration::active_style(
                            effective.background.frame.as_ref(),
                        ),
                    ),
                )
            });
        self.shape_drag_up(window, cx);
        self.history.pause();
        self.canvas_drag = Some(CanvasDrag {
            element,
            start: rect,
            targets: self.canvas_snap_targets(element),
            down: event.position,
            moved: false,
            resize: Some(CanvasResize {
                dir_x,
                dir_y,
                output_width: f64::from(layout.output_size[0]),
                output_height: f64::from(layout.output_size[1]),
                camera_manual: effective.camera.manual_position,
                camera_x: effective.camera.position.x.clone(),
                camera_y: effective.camera.position.y.clone(),
                max_width,
                padding_scale,
                even,
                caption_size: self
                    .project
                    .captions
                    .as_ref()
                    .map_or(0, |captions| captions.settings.size),
            }),
        });
        cx.notify();
        window.refresh();
    }

    pub(crate) fn canvas_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = self.canvas_bounds() else {
            return;
        };
        let Some(drag) = self.canvas_drag.as_ref() else {
            return;
        };
        let delta = (
            f64::from(f32::from(event.position.x - drag.down.x)),
            f64::from(f32::from(event.position.y - drag.down.y)),
        );
        // `if (!state.moved && Math.hypot(...) < 2) return` (`:299-309`): a
        // plain click must not write config.
        if !drag.moved && delta.0.hypot(delta.1) < 2. {
            return;
        }
        self.apply_canvas_drag(delta, event.modifiers.shift, canvas, window, cx);
    }

    fn apply_canvas_drag(
        &mut self,
        delta: (f64, f64),
        shift: bool,
        canvas: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.canvas_drag.as_mut() else {
            return;
        };
        drag.moved = true;
        let start = drag.start;
        let targets = drag.targets.clone();
        let element = drag.element;
        let resize = drag.resize.as_ref().map(|resize| {
            (
                resize.dir_x,
                resize.dir_y,
                resize.output_width,
                resize.output_height,
                resize.camera_manual,
                resize.camera_x.clone(),
                resize.camera_y.clone(),
                resize.max_width,
                resize.padding_scale,
                resize.even,
                resize.caption_size,
            )
        });
        let size = (
            f64::from(f32::from(canvas.size.width)),
            f64::from(f32::from(canvas.size.height)),
        );
        if let Some((
            dir_x,
            dir_y,
            output_w,
            output_h,
            camera_manual,
            camera_x,
            camera_y,
            max_width,
            padding_scale,
            even,
            caption_size,
        )) = resize
        {
            match element {
                CanvasSelection::Display => {
                    let (rect, padding, guides) = display_resize_rect(
                        start,
                        size,
                        delta,
                        (dir_x, dir_y),
                        &targets,
                        shift,
                        DisplayResize {
                            max_width,
                            padding_scale,
                            even,
                        },
                    );
                    self.snap_guides = guides;
                    self.canvas_drag_rect = Some(rect);
                    self.write_canvas_style(
                        crate::editor_sidebar::StyleGroup::Background,
                        |project| {
                            if (project.background.padding - padding).abs() <= 1e-6 {
                                return false;
                            }
                            project.background.padding = padding;
                            true
                        },
                        cx,
                    );
                }
                CanvasSelection::Camera => {
                    let (rect, size_pct, guides) = camera_resize_rect(
                        start,
                        size,
                        delta,
                        (dir_x, dir_y),
                        &targets,
                        shift,
                        CameraResize {
                            output: (output_w, output_h),
                            manual: camera_manual,
                            position: (camera_x, camera_y),
                        },
                    );
                    self.snap_guides = guides;
                    self.canvas_drag_camera_rect = Some(rect);
                    self.write_canvas_style(
                        crate::editor_sidebar::StyleGroup::Camera,
                        |project| {
                            if (f64::from(project.camera.size) - size_pct).abs() <= 1e-6 {
                                return false;
                            }
                            project.camera.size = size_pct as f32;
                            true
                        },
                        cx,
                    );
                }
                CanvasSelection::Mask(_)
                | CanvasSelection::Text(_)
                | CanvasSelection::Image(_)
                | CanvasSelection::Shape(_) => {
                    let (rect, guides) = if let CanvasSelection::Image(index) = element {
                        let Some(segment) = self
                            .project
                            .timeline
                            .as_ref()
                            .and_then(|timeline| timeline.image_segments.get(index))
                        else {
                            return;
                        };
                        (
                            image_resize_rect(
                                start,
                                size,
                                delta,
                                (dir_x, dir_y),
                                f64::from(segment.rotation),
                                segment.lock_aspect,
                            ),
                            Vec::new(),
                        )
                    } else {
                        overlay_resize_rect(start, size, delta, dir_x, dir_y, &targets, shift)
                    };
                    self.snap_guides = guides;
                    self.canvas_overlay_rect = Some(rect);
                    self.write_overlay_rect(element, rect, cx);
                }
                CanvasSelection::Captions => {
                    // Where the renderer drew this caption, its own
                    // position override included.
                    let edge_pinned = self
                        .frame_layout
                        .as_ref()
                        .and_then(|layout| layout.caption)
                        .is_some_and(|caption| caption.is_side_pinned());
                    let next = caption_resize_size(
                        caption_size,
                        (start.w * size.0, start.h * size.1),
                        delta,
                        (dir_x, dir_y),
                        edge_pinned,
                    );
                    self.write_caption_size(next, cx);
                }
            }
            let _ = (window, output_w, output_h);
            return;
        }
        let (center, guides) = match element {
            CanvasSelection::Display => display_drag_center(start, size, delta, &targets, shift),
            CanvasSelection::Camera => camera_drag_center(start, size, delta, &targets, shift),
            CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Shape(_) => {
                let bounds = if let CanvasSelection::Image(index) = element {
                    let rotation = self
                        .project
                        .timeline
                        .as_ref()
                        .and_then(|timeline| timeline.image_segments.get(index))
                        .map_or(0., |segment| f64::from(segment.rotation));
                    image_axis_bounds(start, size, rotation)
                } else {
                    start
                };
                overlay_drag_center(bounds, size, delta, &targets, shift)
            }
            CanvasSelection::Captions => {
                self.make_captions_manual(start, cx);
                caption_drag_center(start, size, delta, &targets, shift)
            }
        };
        self.snap_guides = guides;
        let optimistic = NormRect {
            x: center.x - start.w / 2.,
            y: center.y - start.h / 2.,
            ..start
        };
        match element {
            CanvasSelection::Display => {
                self.canvas_drag_rect = Some(optimistic);
                self.write_display_position(center, cx);
            }
            CanvasSelection::Camera => {
                self.canvas_drag_camera_rect = Some(optimistic);
                self.write_camera_position(center, cx);
            }
            CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Shape(_) => {
                self.canvas_overlay_rect = Some(optimistic);
                self.write_overlay_rect(element, optimistic, cx);
            }
            CanvasSelection::Captions => self.write_caption_center(center, cx),
        }
        let _ = window;
    }

    pub(crate) fn canvas_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shape_drag_up(window, cx);
        let Some(drag) = self.canvas_drag.take() else {
            return;
        };
        let hovered = self
            .player_panel_bounds
            .get()
            .is_some_and(|bounds| bounds.contains(&window.mouse_position()));
        self.set_player_panel_hovered(hovered, cx);
        if !hovered {
            self.hovered_canvas = None;
        }
        let config = self.project.clone();
        self.history.resume(&config);
        self.snap_guides.clear();
        self.canvas_overlay_rect = None;
        if drag.moved {
            self.schedule_save(window, cx);
            match drag.element {
                CanvasSelection::Display => tracing::info!(
                    position = ?self
                        .project
                        .background
                        .display_position
                        .map(|p| format!("{:.6},{:.6}", p.x, p.y)),
                    "canvas display drag"
                ),
                CanvasSelection::Camera => tracing::info!(
                    position = ?self
                        .project
                        .camera
                        .manual_position
                        .map(|p| format!("{:.6},{:.6}", p.x, p.y)),
                    "canvas camera drag"
                ),
                CanvasSelection::Mask(index) => {
                    tracing::info!(index, "canvas mask drag");
                }
                CanvasSelection::Text(index) => {
                    tracing::info!(index, "canvas text drag");
                }
                CanvasSelection::Image(index) => {
                    tracing::info!(index, "canvas image drag");
                }
                CanvasSelection::Captions => tracing::info!(
                    position = ?self
                        .project
                        .captions
                        .as_ref()
                        .and_then(|captions| captions.settings.manual_position)
                        .map(|p| format!("{:.6},{:.6}", p.x, p.y)),
                    "canvas captions drag"
                ),
                CanvasSelection::Shape(index) => {
                    tracing::info!(index, "canvas shape drag");
                }
            }
        }
        cx.notify();
    }

    /// One arrow press on a selected element (`:563-720`).
    pub(crate) fn canvas_nudge(
        &mut self,
        direction: (f64, f64),
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(selected) = self.canvas_selection else {
            return false;
        };
        if !self.canvas_overlay_visible() || matches!(selected, CanvasSelection::Shape(_)) {
            return false;
        }
        if let CanvasSelection::Image(index) = selected
            && !self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.image_segments.get(index))
                .is_some_and(|segment| {
                    segment.is_active_at(self.preview_or_playhead()) && segment.opacity > 0.
                })
        {
            return false;
        }
        let (Some(canvas), Some(rect)) = (self.canvas_bounds(), self.element_rect(selected)) else {
            return false;
        };
        if matches!(selected, CanvasSelection::Display)
            && (!self.show_display() || !self.display_draggable())
        {
            return false;
        }
        if matches!(selected, CanvasSelection::Camera) && !self.show_camera() {
            return false;
        }
        let size = (
            f64::from(f32::from(canvas.size.width)),
            f64::from(f32::from(canvas.size.height)),
        );
        let center = match selected {
            CanvasSelection::Display => display_nudge_center(rect, size, direction, shift),
            CanvasSelection::Camera => camera_nudge_center(rect, size, direction, shift),
            CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Shape(_) => overlay_nudge_center(rect, direction, shift),
            CanvasSelection::Captions => {
                self.make_captions_manual(rect, cx);
                caption_nudge_center(rect, size, direction, shift)
            }
        };
        let optimistic = NormRect {
            x: center.x - rect.w / 2.,
            y: center.y - rect.h / 2.,
            ..rect
        };
        match selected {
            CanvasSelection::Display => {
                self.canvas_drag_rect = Some(optimistic);
                self.write_display_position(center, cx);
            }
            CanvasSelection::Camera => {
                self.canvas_drag_camera_rect = Some(optimistic);
                self.write_camera_position(center, cx);
            }
            CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Shape(_) => {
                self.canvas_overlay_rect = Some(optimistic);
                self.write_overlay_rect(selected, optimistic, cx);
            }
            CanvasSelection::Captions => self.write_caption_center(center, cx),
        }
        self.schedule_save(window, cx);
        true
    }

    fn write_display_position(&mut self, center: XY<f64>, cx: &mut Context<Self>) {
        self.write_canvas_style(
            crate::editor_sidebar::StyleGroup::Background,
            |project| {
                if project.background.display_position == Some(center) {
                    return false;
                }
                project.background.display_position = Some(center);
                true
            },
            cx,
        );
    }

    fn write_camera_position(&mut self, center: XY<f64>, cx: &mut Context<Self>) {
        self.write_canvas_style(
            crate::editor_sidebar::StyleGroup::Camera,
            |project| {
                if project.camera.manual_position == Some(center) {
                    return false;
                }
                project.camera.manual_position = Some(center);
                true
            },
            cx,
        );
    }

    /// Moving a caption that sits at a preset spot switches it to Manual,
    /// centred where it is drawn, so the drag carries on from there. The
    /// setting changes, and so does the caption's own placement override
    /// when it has one, since the renderer reads the override first.
    fn make_captions_manual(&mut self, drawn: NormRect, cx: &mut Context<Self>) {
        let time = self.preview_or_playhead();
        if switch_captions_to_manual(&mut self.project, time, drawn) {
            self.project_changed_live(cx);
        }
    }

    fn write_caption_size(&mut self, size: u32, cx: &mut Context<Self>) {
        let Some(captions) = self.project.captions.as_mut() else {
            return;
        };
        if captions.settings.size == size {
            return;
        }
        captions.settings.size = size;
        self.project_changed_live(cx);
    }

    /// The manual caption centre.
    fn write_caption_center(&mut self, center: XY<f64>, cx: &mut Context<Self>) {
        let Some(captions) = self.project.captions.as_mut() else {
            return;
        };
        let next = XY::new(center.x as f32, center.y as f32);
        if captions.settings.manual_position == Some(next) {
            return;
        }
        captions.settings.manual_position = Some(next);
        self.project_changed_live(cx);
    }

    /// The style segment a canvas edit of `group` writes into, if any.
    fn canvas_style_target(&self, group: crate::editor_sidebar::StyleGroup) -> Option<usize> {
        use crate::editor_sidebar::StyleGroup;
        let time = self.preview_or_playhead();
        let target = self.project.timeline.as_ref().and_then(|timeline| {
            timeline
                .style_segments
                .iter()
                .enumerate()
                .filter(|(_, segment)| {
                    segment.is_active_at(time)
                        && match group {
                            StyleGroup::Background => segment.overrides.background.is_some(),
                            StyleGroup::Camera => segment.overrides.camera.is_some(),
                            StyleGroup::Cursor => segment.overrides.cursor.is_some(),
                        }
                })
                .max_by(|(ai, a), (bi, b)| {
                    a.track
                        .cmp(&b.track)
                        .then(a.start.total_cmp(&b.start))
                        .then(ai.cmp(bi))
                })
                .map(|(index, _)| index)
        });
        self.selected_style_index().or(target)
    }

    fn write_canvas_style(
        &mut self,
        group: crate::editor_sidebar::StyleGroup,
        change: impl FnOnce(&mut cap_project::ProjectConfiguration) -> bool,
        cx: &mut Context<Self>,
    ) {
        let changed = match self.canvas_style_target(group) {
            Some(index) => crate::editor_sidebar::apply_style_control_change(
                &mut self.project,
                index,
                group,
                change,
            ),
            None => change(&mut self.project),
        };
        if changed {
            self.project_changed_live(cx);
        }
    }

    pub(crate) fn element_rect(&self, element: CanvasSelection) -> Option<NormRect> {
        match element {
            CanvasSelection::Display => self.display_rect(),
            CanvasSelection::Camera => self.camera_rect(),
            CanvasSelection::Image(index) => {
                if self
                    .canvas_drag
                    .as_ref()
                    .is_some_and(|drag| drag.element == element)
                    && let Some(rect) = self.canvas_overlay_rect
                {
                    return Some(rect);
                }
                let segment = self.project.timeline.as_ref()?.image_segments.get(index)?;
                Some(NormRect {
                    x: segment.center.x - segment.size.x / 2.,
                    y: segment.center.y - segment.size.y / 2.,
                    w: segment.size.x,
                    h: segment.size.y,
                })
            }
            CanvasSelection::Mask(index) => {
                if self
                    .canvas_drag
                    .as_ref()
                    .is_some_and(|drag| drag.element == element)
                    && let Some(rect) = self.canvas_overlay_rect
                {
                    return Some(rect);
                }
                overlay_rect_from_center_size(
                    self.project.timeline.as_ref()?.mask_segments.get(index)?,
                )
            }
            CanvasSelection::Shape(index) => Some(crate::editor_shapes::shape_bounds(
                self.project.timeline.as_ref()?.shape_segments.get(index)?,
            )),
            CanvasSelection::Text(index) => {
                if self
                    .canvas_drag
                    .as_ref()
                    .is_some_and(|drag| drag.element == element)
                    && let Some(rect) = self.canvas_overlay_rect
                {
                    return Some(rect);
                }
                let segment = self.project.timeline.as_ref()?.text_segments.get(index)?;
                Some(NormRect {
                    x: segment.center.x - segment.size.x / 2.,
                    y: segment.center.y - segment.size.y / 2.,
                    w: segment.size.x,
                    h: segment.size.y,
                })
            }
            CanvasSelection::Captions => self.caption_rect(),
        }
    }

    fn write_overlay_rect(
        &mut self,
        element: CanvasSelection,
        rect: NormRect,
        cx: &mut Context<Self>,
    ) {
        let center = XY {
            x: rect.x + rect.w / 2.,
            y: rect.y + rect.h / 2.,
        };
        let size = XY {
            x: rect.w.max(0.01),
            y: rect.h.max(0.01),
        };
        let Some(timeline) = self.project.timeline.as_mut() else {
            return;
        };
        match element {
            CanvasSelection::Image(index) => {
                let Some(segment) = timeline.image_segments.get_mut(index) else {
                    return;
                };
                segment.center = center;
                segment.size = size;
            }
            CanvasSelection::Mask(index) => {
                let Some(segment) = timeline.mask_segments.get_mut(index) else {
                    return;
                };
                segment.center = center;
                segment.size = size;
                segment.keyframes.position.clear();
                segment.keyframes.size.clear();
            }
            CanvasSelection::Text(index) => {
                let Some(segment) = timeline.text_segments.get_mut(index) else {
                    return;
                };
                segment.center = center;
                segment.size = size;
            }
            CanvasSelection::Shape(index) => {
                let Some(segment) = timeline.shape_segments.get_mut(index) else {
                    return;
                };
                segment.from = XY::new(rect.x, rect.y);
                segment.to = XY::new(rect.x + rect.w, rect.y + rect.h);
            }
            _ => return,
        }
        self.project_changed_live(cx);
    }

    pub(crate) fn set_player_panel_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.player_panel_hovered != hovered {
            self.player_panel_hovered = hovered;
            if !hovered && self.canvas_drag.is_none() {
                self.hovered_canvas = None;
            }
            cx.notify();
        }
    }

    fn set_canvas_hover(
        &mut self,
        element: CanvasSelection,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let next = if hovered {
            Some(element)
        } else if self.hovered_canvas == Some(element) {
            None
        } else {
            self.hovered_canvas
        };
        if self.hovered_canvas != next {
            self.hovered_canvas = next;
            cx.notify();
        }
    }

    fn select_active_zoom(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.active_zoom_index() else {
            return;
        };
        self.canvas_selection = None;
        self.set_selection(
            Some(crate::editor_edits::Selection::single(
                TrackKind::Zoom,
                index,
            )),
            cx,
        );
    }

    /// The boxes, labels, handles and smart guides. Positioned in the
    /// letterboxed frame's own space -- `CanvasElementsOverlay` is mounted
    /// inside `size()` (`Player.tsx:636`), not the player pane.
    pub(crate) fn render_canvas_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.canvas_overlay_visible()
            || (!self.player_panel_hovered
                && self.canvas_drag.is_none()
                && self.shape_drag.is_none()
                && self.shape_tool.is_none())
        {
            return None;
        }
        let player = self.player_frame_rect.get()?;
        let (cw, ch) = (
            f32::from(player.frame.size.width),
            f32::from(player.frame.size.height),
        );
        let origin_x = player.frame.origin.x - player.container.origin.x;
        let origin_y = player.frame.origin.y - player.container.origin.y;

        let mut layer = div()
            .absolute()
            .left(origin_x)
            .top(origin_y)
            .w(player.frame.size.width)
            .h(player.frame.size.height)
            .overflow_hidden();

        if self.canvas_selection.is_some() || self.selection.is_some() {
            layer = layer.child(
                div()
                    .id("canvas-deselect")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.set_selection(None, cx);
                            this.canvas_selection = None;
                            cx.notify();
                            window.refresh();
                        }),
                    ),
            );
        }

        if self.show_display()
            && let Some(rect) = self.display_rect()
        {
            layer =
                layer.child(self.render_element_box(CanvasSelection::Display, rect, (cw, ch), cx));
        }
        if self.show_camera()
            && let Some(rect) = self.camera_rect()
        {
            layer =
                layer.child(self.render_element_box(CanvasSelection::Camera, rect, (cw, ch), cx));
        }
        let time = self.preview_or_playhead();
        let overlay_order = self.project.overlay_tracks();
        if let Some(timeline) = self.project.timeline.as_ref() {
            for track in overlay_order.iter().rev() {
                match track.kind {
                    OverlayTrackKind::Mask => {
                        for (index, segment) in timeline
                            .mask_segments
                            .iter()
                            .enumerate()
                            .filter(|(_, segment)| segment.track == track.track)
                        {
                            if !(segment.enabled && time >= segment.start && time < segment.end) {
                                continue;
                            }
                            let element = CanvasSelection::Mask(index);
                            if let Some(rect) = self.element_rect(element) {
                                layer = layer.child(self.render_element_box(
                                    element,
                                    rect,
                                    (cw, ch),
                                    cx,
                                ));
                            }
                        }
                    }
                    OverlayTrackKind::Image => {
                        for (index, _) in
                            timeline
                                .image_segments
                                .iter()
                                .enumerate()
                                .filter(|(_, segment)| {
                                    segment.track == track.track
                                        && segment.is_active_at(time)
                                        && segment.opacity > 0.
                                })
                        {
                            if let Some(rect) = self.element_rect(CanvasSelection::Image(index)) {
                                layer =
                                    layer.child(self.render_image_box(index, rect, (cw, ch), cx));
                            }
                        }
                    }
                    OverlayTrackKind::Shape => {}
                    OverlayTrackKind::Text => {
                        for (index, segment) in timeline
                            .text_segments
                            .iter()
                            .enumerate()
                            .filter(|(_, segment)| segment.track == track.track)
                        {
                            if !(time >= segment.start && time < segment.end && segment.enabled) {
                                continue;
                            }
                            let element = CanvasSelection::Text(index);
                            if let Some(rect) = self.element_rect(element) {
                                layer = layer.child(self.render_element_box(
                                    element,
                                    rect,
                                    (cw, ch),
                                    cx,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if self.show_captions()
            && let Some(rect) = self.caption_rect()
        {
            layer =
                layer.child(self.render_element_box(CanvasSelection::Captions, rect, (cw, ch), cx));
        }
        if let Some(shapes) = self.render_shapes_layer(cx) {
            layer = layer.child(shapes);
        }
        for guide in &self.snap_guides {
            let color = gpui::rgb(0xFF3B6B);
            layer = layer.child(match guide.axis {
                GuideAxis::V => div()
                    .absolute()
                    .left(px(guide.pos as f32 * cw))
                    .top(px(guide.start as f32 * ch))
                    .w(px(1.))
                    .h(px((guide.end - guide.start) as f32 * ch))
                    .bg(color),
                GuideAxis::H => div()
                    .absolute()
                    .top(px(guide.pos as f32 * ch))
                    .left(px(guide.start as f32 * cw))
                    .h(px(1.))
                    .w(px((guide.end - guide.start) as f32 * cw))
                    .bg(color),
            });
        }

        Some(layer.into_any_element())
    }

    fn render_element_box(
        &self,
        element: CanvasSelection,
        rect: NormRect,
        canvas: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let selected = self.canvas_selection == Some(element);
        let hovered = self.hovered_canvas == Some(element)
            && !self.hovering_visible_shape()
            && self.shape_tool.is_none()
            && self.shape_drag.is_none();
        let dragging = self
            .canvas_drag
            .as_ref()
            .is_some_and(|drag| drag.element == element);
        let show = selected || hovered || dragging;
        let (draggable, resizable, locked_message) = match element {
            CanvasSelection::Display => (
                self.display_draggable(),
                self.display_draggable(),
                (!self.display_draggable()).then(tr::editor::canvas::screen_locked),
            ),
            CanvasSelection::Camera => (
                true,
                self.camera_resizable(),
                (!self.camera_resizable()).then(tr::editor::canvas::camera_follows_zoom),
            ),
            CanvasSelection::Mask(_)
            | CanvasSelection::Text(_)
            | CanvasSelection::Image(_)
            | CanvasSelection::Shape(_) => (true, true, None),
            CanvasSelection::Captions => (true, true, None),
        };
        let has_handles = resizable;

        let left = rect.x as f32 * canvas.0;
        let top = rect.y as f32 * canvas.1;
        let width = rect.w as f32 * canvas.0;
        let height = rect.h as f32 * canvas.1;
        let id = element.element_id();
        let box_id = id.clone();

        let border = if selected {
            Hsla::from(theme.blue_9)
        } else if hovered || dragging {
            Hsla::from(theme.blue_6)
        } else {
            gpui::transparent_black()
        };

        let mut box_el = div()
            .id(box_id)
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .cursor(if draggable {
                CursorStyle::OpenHand
            } else {
                CursorStyle::Arrow
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(6.))
                    .border_2()
                    .border_color(border),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_canvas_hover(element, *hovered, cx);
            }))
            // Boxes overlap -- a mask sits on the display -- and gpui runs
            // every containing sibling's listener topmost-first, so without
            // the stop the display would hijack the drag one event later.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_canvas_move(element, event, window, cx);
                }),
            );

        // The caption is drawn over every other element, so its box takes the
        // pointer from the boxes under it; otherwise the screen box under it
        // can win the hover and light up while the caption is the target.
        if element == CanvasSelection::Captions {
            box_el = box_el.occlude();
        }

        if show {
            let label_left = (6. - left).max(6.);
            let label_top = if top >= 28. { -24. } else { (6. - top).max(6.) };
            box_el = box_el.child(
                div()
                    .absolute()
                    .left(px(label_left))
                    .top(px(label_top))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(Hsla::from(theme.editor.accent_fill))
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(gpui::white())
                    .child(element.label()),
            );

            if let Some(message) = locked_message {
                box_el = box_el.child(
                    div()
                        .id(SharedString::from(format!("{id}-locked")))
                        .absolute()
                        .left(px(canvas.0 / 2. - left))
                        .top(px(10. - top))
                        .ml(px(-4.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(gpui::hsla(0., 0., 0., 0.8))
                        .text_size(px(12.))
                        .text_color(gpui::white())
                        .child(message)
                        .child(
                            div()
                                .id(SharedString::from(format!("{id}-edit-zoom")))
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(gpui::hsla(0., 0., 1., 0.15))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr::editor::canvas::edit_zoom())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event, _, cx| {
                                        cx.stop_propagation();
                                        let _ = event;
                                        this.select_active_zoom(cx);
                                    }),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| cx.stop_propagation()),
                        ),
                );
            }

            let flush = (
                left <= 6.,
                top <= 6.,
                left + width >= canvas.0 - 6.,
                top + height >= canvas.1 - 6.,
            );
            for (dir_x, dir_y, cursor) in [
                (-1_i8, -1_i8, CursorStyle::ResizeUpLeftDownRight),
                (1, -1, CursorStyle::ResizeUpRightDownLeft),
                (-1, 1, CursorStyle::ResizeUpRightDownLeft),
                (1, 1, CursorStyle::ResizeUpLeftDownRight),
            ]
            .into_iter()
            .filter(|_| has_handles)
            {
                let hx = if dir_x < 0 {
                    if flush.0 { 0. } else { -6. }
                } else if flush.2 {
                    width - 12.
                } else {
                    width - 6.
                };
                let hy = if dir_y < 0 {
                    if flush.1 { 0. } else { -6. }
                } else if flush.3 {
                    height - 12.
                } else {
                    height - 6.
                };
                let handle_id = format!(
                    "{id}-{}{}",
                    if dir_x < 0 { "w" } else { "e" },
                    if dir_y < 0 { "n" } else { "s" }
                );
                box_el = box_el.child(
                    div()
                        .id(SharedString::from(handle_id))
                        .absolute()
                        .left(px(hx))
                        .top(px(hy))
                        .size(px(12.))
                        .cursor(if resizable {
                            cursor
                        } else {
                            CursorStyle::OperationNotAllowed
                        })
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .border_1()
                                .border_color(gpui::white())
                                .bg(if resizable {
                                    Hsla::from(theme.blue_9)
                                } else {
                                    with_alpha(theme.gray_8, 0.6)
                                }),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.begin_canvas_resize(element, dir_x, dir_y, event, window, cx);
                            }),
                        ),
                );
            }
        }

        box_el.into_any_element()
    }
}

fn with_alpha(color: gpui::Rgba, alpha: f32) -> Hsla {
    let mut hsla = Hsla::from(color);
    hsla.a = alpha;
    hsla
}

#[cfg(test)]
fn rect_contains(canvas: Bounds<Pixels>, rect: NormRect, position: Point<Pixels>) -> bool {
    let x = f64::from(f32::from(position.x - canvas.origin.x))
        / f64::from(f32::from(canvas.size.width)).max(1.);
    let y = f64::from(f32::from(position.y - canvas.origin.y))
        / f64::from(f32::from(canvas.size.height)).max(1.);
    x >= rect.x && x <= rect.x + rect.w && y >= rect.y && y <= rect.y + rect.h
}

pub fn canvas_rect_cell() -> CanvasRect {
    Rc::new(Cell::new(None))
}

pub fn camera_drag_center(
    rect: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    targets: &SnapTargets,
    shift: bool,
) -> (XY<f64>, Vec<SnapGuide>) {
    let raw = NormRect {
        x: rect.x + delta.0 / canvas.0.max(1.),
        y: rect.y + delta.1 / canvas.1.max(1.),
        ..rect
    };
    let (dx, dy, guides) = if shift {
        (0., 0., Vec::new())
    } else {
        snap_moving_rect(
            raw,
            targets,
            SNAP_PX / canvas.0.max(1.),
            SNAP_PX / canvas.1.max(1.),
        )
    };
    let x = clamp(raw.x + dx, 0., (1. - raw.w).max(0.));
    let y = clamp(raw.y + dy, 0., (1. - raw.h).max(0.));
    (XY::new(x + raw.w / 2., y + raw.h / 2.), guides)
}

pub fn camera_nudge_center(
    rect: NormRect,
    canvas: (f64, f64),
    direction: (f64, f64),
    shift: bool,
) -> XY<f64> {
    let step = if shift { 10. } else { 1. };
    let x = clamp(
        rect.x + (direction.0 * step) / canvas.0.max(1.),
        0.,
        (1. - rect.w).max(0.),
    );
    let y = clamp(
        rect.y + (direction.1 * step) / canvas.1.max(1.),
        0.,
        (1. - rect.h).max(0.),
    );
    XY::new(x + rect.w / 2., y + rect.h / 2.)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapAxis {
    X,
    Y,
}

struct CornerSnap {
    axis: Option<SnapAxis>,
    x: f64,
    y: f64,
    guides: Vec<SnapGuide>,
}

fn snap_resize_corner(
    corner: (f64, f64),
    targets: &SnapTargets,
    threshold_x: f64,
    threshold_y: f64,
) -> CornerSnap {
    let sx = snap_axis(&[corner.0], &targets.v, threshold_x);
    let sy = snap_axis(&[corner.1], &targets.h, threshold_y);
    let use_x = sx.filter(|(dx, _)| sy.is_none_or(|(dy, _)| dx.abs() <= dy.abs()));
    if let Some((dx, line)) = use_x {
        return CornerSnap {
            axis: Some(SnapAxis::X),
            x: corner.0 + dx,
            y: corner.1,
            guides: vec![SnapGuide {
                axis: GuideAxis::V,
                pos: line.pos,
                start: 0.,
                end: 1.,
                kind: line.kind,
            }],
        };
    }
    if let Some((dy, line)) = sy {
        return CornerSnap {
            axis: Some(SnapAxis::Y),
            x: corner.0,
            y: corner.1 + dy,
            guides: vec![SnapGuide {
                axis: GuideAxis::H,
                pos: line.pos,
                start: 0.,
                end: 1.,
                kind: line.kind,
            }],
        };
    }
    CornerSnap {
        axis: None,
        x: corner.0,
        y: corner.1,
        guides: Vec::new(),
    }
}

fn resolve_scale(
    start: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    direction: (i8, i8),
    anchor: (f64, f64),
    targets: &SnapTargets,
    shift: bool,
) -> (f64, Vec<SnapGuide>) {
    let (dir_x, dir_y) = direction;
    let dx_n = delta.0 / canvas.0.max(1.);
    let dy_n = delta.1 / canvas.1.max(1.);
    let outward = dx_n * f64::from(dir_x) + dy_n * f64::from(dir_y);
    let mut scale = 1. + (2. * outward) / (start.w + start.h);
    let mut guides = Vec::new();
    if !shift {
        let corner0 = (
            start.x + if dir_x > 0 { start.w } else { 0. },
            start.y + if dir_y > 0 { start.h } else { 0. },
        );
        let raw_corner = (
            anchor.0 + (corner0.0 - anchor.0) * scale,
            anchor.1 + (corner0.1 - anchor.1) * scale,
        );
        let snap = snap_resize_corner(
            raw_corner,
            targets,
            SNAP_PX / canvas.0.max(1.),
            SNAP_PX / canvas.1.max(1.),
        );
        if snap.axis == Some(SnapAxis::X) && (corner0.0 - anchor.0).abs() > 1e-6 {
            scale = (snap.x - anchor.0) / (corner0.0 - anchor.0);
        } else if snap.axis == Some(SnapAxis::Y) && (corner0.1 - anchor.1).abs() > 1e-6 {
            scale = (snap.y - anchor.1) / (corner0.1 - anchor.1);
        }
        guides = snap.guides;
    }
    (scale.max(0.05), guides)
}

fn display_resize_scales(rect: NormRect, layout: &FrameLayout, has_aspect: bool) -> (f64, f64) {
    let width = f64::from(layout.output_size[0]).max(1.);
    let height = f64::from(layout.output_size[1]).max(1.);
    let content_aspect = (rect.w * width) / (rect.h * height).max(1e-6);
    let frame_aspect = width / height;
    let max_width = 1f64.min(content_aspect / frame_aspect);
    let k = if !has_aspect {
        1.
    } else if content_aspect <= frame_aspect {
        content_aspect.max(1.)
    } else {
        (1. / content_aspect).max(1.)
    };
    (max_width, (2. * k * 0.4) / 100.)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvenResize {
    output: (f64, f64),
    /// Recording aspect in output pixels; padding is laid out around it.
    content_aspect: f64,
    fixed_aspect: bool,
    fixed_canvas: bool,
    /// The dragged card (frame included) as a share of the padding box it is
    /// fitted into: (1, 1) without a frame.
    card_in_box: (f64, f64),
}

impl EvenResize {
    fn new(
        rect: NormRect,
        layout: &FrameLayout,
        fixed_aspect: bool,
        fixed_canvas: bool,
        insets: cap_rendering::frame_chrome::ChromeInsets,
    ) -> Self {
        let output = (
            f64::from(layout.output_size[0]).max(1.),
            f64::from(layout.output_size[1]).max(1.),
        );
        let card = ((rect.w * output.0).max(1e-6), (rect.h * output.1).max(1e-6));
        Self::from_card(output, card, fixed_aspect, fixed_canvas, insets)
    }

    /// The renderer pads the recording, then fits the framed card inside that
    /// box, so recover the recording's aspect and the box from the card and
    /// the frame's insets (fractions of the recording height).
    fn from_card(
        output: (f64, f64),
        card: (f64, f64),
        fixed_aspect: bool,
        fixed_canvas: bool,
        insets: cap_rendering::frame_chrome::ChromeInsets,
    ) -> Self {
        let content_height = card.1 / (1. + insets.top + insets.bottom);
        let content_aspect = (card.0 / content_height - insets.left - insets.right).max(1e-6);
        let box_size = if card.0 / card.1 >= content_aspect {
            (card.0, card.0 / content_aspect)
        } else {
            (card.1 * content_aspect, card.1)
        };
        Self {
            output,
            content_aspect,
            fixed_aspect,
            fixed_canvas,
            card_in_box: (card.0 / box_size.0, card.1 / box_size.1),
        }
    }

    /// Padding (0..100) that makes the display `width` of the frame wide.
    fn padding_for_width(self, width: f64) -> f64 {
        let (output_w, output_h) = self.output;
        let aspect = self.content_aspect;
        let ratio = if self.fixed_aspect {
            // The canvas stays put: the display fits a box inset by a share
            // of the canvas's shorter side, so solve for that inset.
            let from_width = (output_w - width * output_w) / 2.;
            let from_height = (output_h - width * output_w / aspect) / 2.;
            let inset = (from_width.min(from_height) / output_w.min(output_h)).clamp(0., 0.4999);
            inset / (1. - 2. * inset)
        } else if self.fixed_canvas {
            // The padded screen (content height 1) is fitted into the
            // unchanged canvas; solve each axis's fit for the content height
            // in pixels and keep the one that binds.
            let shorter = aspect.min(1.);
            let height = (width * output_w / aspect).max(1e-6);
            let from_width = (output_w / height - aspect) / (2. * shorter);
            let from_height = (output_h / height - 1.) / (2. * shorter);
            from_width.min(from_height)
        } else {
            // The canvas grows around the display by `ratio` times its
            // shorter side on every edge.
            let shorter_over_width = aspect.recip().min(1.);
            (1. / width.max(1e-6) - 1.) / (2. * shorter_over_width)
        };
        clamp(ratio * 100., 0., 100.)
    }

    /// Display size as fractions of the frame at `padding`.
    fn size_at(self, padding: f64) -> (f64, f64) {
        let ratio = padding / 100.;
        let aspect = self.content_aspect;
        if self.fixed_aspect {
            let (output_w, output_h) = self.output;
            let inset = output_w.min(output_h) * ratio / (1. + 2. * ratio);
            let available = (
                (output_w - 2. * inset).max(1.),
                (output_h - 2. * inset).max(1.),
            );
            let (width, height) = if aspect <= available.0 / available.1 {
                (available.1 * aspect, available.1)
            } else {
                (available.0, available.0 / aspect)
            };
            (width / output_w, height / output_h)
        } else if self.fixed_canvas {
            let (output_w, output_h) = self.output;
            let margin = 2. * ratio * aspect.min(1.);
            let height = (output_w / (aspect + margin)).min(output_h / (1. + margin));
            (aspect * height / output_w, height / output_h)
        } else {
            (
                1. / (1. + 2. * ratio * aspect.recip().min(1.)),
                1. / (1. + 2. * ratio * aspect.min(1.)),
            )
        }
    }
}

struct DisplayResize {
    max_width: f64,
    padding_scale: f64,
    even: Option<EvenResize>,
}

fn display_resize_rect(
    start: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    direction: (i8, i8),
    targets: &SnapTargets,
    shift: bool,
    resize: DisplayResize,
) -> (NormRect, f64, Vec<SnapGuide>) {
    let DisplayResize {
        max_width,
        padding_scale,
        even,
    } = resize;
    let anchor = (start.x + start.w / 2., start.y + start.h / 2.);
    let (scale, guides) = resolve_scale(start, canvas, delta, direction, anchor, targets, shift);
    let target_width = (start.w * scale).max(1e-6);
    if let Some(even) = even {
        let padding = even.padding_for_width(target_width / even.card_in_box.0);
        let (w, h) = even.size_at(padding);
        let (w, h) = (w * even.card_in_box.0, h * even.card_in_box.1);
        return (
            NormRect {
                x: clamp(anchor.0 - w / 2., 0., (1. - w).max(0.)),
                y: clamp(anchor.1 - h / 2., 0., (1. - h).max(0.)),
                w,
                h,
            },
            padding,
            guides,
        );
    }
    let padding = clamp(
        (max_width / target_width - 1.) / padding_scale.max(1e-9),
        0.,
        100.,
    );
    let new_width = max_width / (1. + padding_scale * padding);
    let applied = new_width / start.w;
    let w = start.w * applied;
    let h = start.h * applied;
    (
        NormRect {
            x: clamp(anchor.0 - w / 2., 0., (1. - w).max(0.)),
            y: clamp(anchor.1 - h / 2., 0., (1. - h).max(0.)),
            w,
            h,
        },
        padding,
        guides,
    )
}

struct CameraResize {
    output: (f64, f64),
    manual: Option<XY<f64>>,
    position: (CameraXPosition, CameraYPosition),
}

fn camera_resize_rect(
    start: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    direction: (i8, i8),
    targets: &SnapTargets,
    shift: bool,
    resize: CameraResize,
) -> (NormRect, f64, Vec<SnapGuide>) {
    let CameraResize {
        output: (output_w, output_h),
        manual,
        position: (enum_x, enum_y),
    } = resize;
    let anchor = if manual.is_some() {
        (start.x + start.w / 2., start.y + start.h / 2.)
    } else {
        (
            match enum_x {
                CameraXPosition::Left => start.x,
                CameraXPosition::Center => start.x + start.w / 2.,
                CameraXPosition::Right => start.x + start.w,
            },
            match enum_y {
                CameraYPosition::Top => start.y,
                CameraYPosition::Bottom => start.y + start.h,
            },
        )
    };
    let (scale, guides) = resolve_scale(start, canvas, delta, direction, anchor, targets, shift);
    let min_axis = output_w.min(output_h);
    let cam_pad = 50. * (output_h / 1080.);
    let min_dim0 = (start.w * output_w).min(start.h * output_h);
    let size_pct = clamp(
        ((min_dim0 * scale - cam_pad) / min_axis.max(1e-9)) * 100.,
        20.,
        80.,
    );
    let applied = ((size_pct / 100.) * min_axis + cam_pad) / min_dim0.max(1e-9);
    let w = start.w * applied;
    let h = start.h * applied;
    (
        NormRect {
            x: clamp(
                anchor.0 - (anchor.0 - start.x) * applied,
                0.,
                (1. - w).max(0.),
            ),
            y: clamp(
                anchor.1 - (anchor.1 - start.y) * applied,
                0.,
                (1. - h).max(0.),
            ),
            w,
            h,
        },
        size_pct,
        guides,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: u32, height: u32, display: [f32; 4]) -> FrameLayout {
        FrameLayout {
            display,
            display_content: display,
            camera: None,
            output_size: [width, height],
            caption: None,
        }
    }

    fn even_resize(
        output: (f64, f64),
        aspect: f64,
        fixed_aspect: bool,
        fixed_canvas: bool,
    ) -> EvenResize {
        EvenResize {
            output,
            content_aspect: aspect,
            fixed_aspect,
            fixed_canvas,
            card_in_box: (1., 1.),
        }
    }

    #[test]
    fn even_resize_reads_a_framed_card_as_its_recording() {
        // A 1920 x 1080 recording at Even padding 10 (2136 x 1296 canvas)
        // with a browser frame: the card is the recording plus the bar, fitted
        // into the 1920 x 1080 box padding leaves.
        let insets = cap_rendering::frame_chrome::chrome_insets(cap_project::FrameStyle::Browser);
        let content_h = (1920. / (16. / 9. + insets.left + insets.right))
            .min(1080. / (1. + insets.top + insets.bottom));
        let card = (
            content_h * (16. / 9. + insets.left + insets.right),
            content_h * (1. + insets.top + insets.bottom),
        );
        let resize = EvenResize::from_card((2136., 1296.), card, false, false, insets);
        assert!((resize.content_aspect - 16. / 9.).abs() < 1e-9);
        let box_width = card.0 / 2136. / resize.card_in_box.0;
        assert!((resize.padding_for_width(box_width) - 10.).abs() < 1e-6);
    }

    #[test]
    fn even_resize_inverts_its_own_layout() {
        for (output, aspect) in [
            ((2136., 1296.), 16. / 9.),
            ((1296., 2136.), 9. / 16.),
            ((1920., 1080.), 1.6),
        ] {
            for (fixed_aspect, fixed_canvas) in [(false, false), (true, false), (false, true)] {
                let resize = even_resize(output, aspect, fixed_aspect, fixed_canvas);
                for padding in [0., 2.5, 10., 25., 40.] {
                    let (width, _) = resize.size_at(padding);
                    let back = resize.padding_for_width(width);
                    assert!(
                        (back - padding).abs() < 1e-6,
                        "{output:?} {aspect} fixed aspect {fixed_aspect} fixed canvas {fixed_canvas}: {padding} -> {back}"
                    );
                }
            }
        }
    }

    #[test]
    fn even_resize_in_a_style_segment_keeps_the_base_canvas() {
        // Base project unpadded (1920 x 1080 canvas); the segment pads 10
        // evenly, so its 2136 x 1296 layout is fitted into the base canvas.
        let resize = even_resize((1920., 1080.), 16. / 9., false, true);
        let (width, height) = resize.size_at(10.);
        assert!((width - 1600. / 1920.).abs() < 1e-9 && (height - 900. / 1080.).abs() < 1e-9);
        assert!((resize.padding_for_width(1600. / 1920.) - 10.).abs() < 1e-9);
        // The growing canvas would read the same width as more padding.
        let growing = even_resize((1920., 1080.), 16. / 9., false, false);
        assert!(growing.padding_for_width(1600. / 1920.) > 15.);
    }

    #[test]
    fn a_point_inside_the_normalised_rect_hits() {
        let canvas = Bounds {
            origin: gpui::point(px(100.), px(50.)),
            size: gpui::size(px(200.), px(100.)),
        };
        let rect = NormRect {
            x: 0.25,
            y: 0.25,
            w: 0.5,
            h: 0.5,
        };
        assert!(rect_contains(canvas, rect, gpui::point(px(200.), px(100.)),));
        assert!(!rect_contains(canvas, rect, gpui::point(px(110.), px(55.))));
    }

    #[test]
    fn a_layout_rect_normalises_against_the_output_frame() {
        // A 1920x1080 output with the display card inset 10% each side.
        let layout = layout(1920, 1080, [192., 108., 1728., 972.]);
        let rect = norm_rect(layout.display, &layout);
        assert!((rect.x - 0.1).abs() < 1e-9);
        assert!((rect.w - 0.8).abs() < 1e-9);
        assert!((rect.h - 0.8).abs() < 1e-9);
    }

    #[test]
    fn a_drag_maps_canvas_pixels_onto_normalised_centre() {
        let rect = NormRect {
            x: 0.1,
            y: 0.1,
            w: 0.8,
            h: 0.8,
        };
        // No snap targets at all, so the mapping is bare arithmetic.
        let targets = SnapTargets::default();
        // A 700x394 canvas, dragged 70px right and 39.4px down = exactly 0.1
        // of the frame each way. Centre 0.5, 0.5 -> 0.6, 0.6.
        let (center, guides) = display_drag_center(rect, (700., 394.), (70., 39.4), &targets, true);
        assert!((center.x - 0.6).abs() < 1e-9);
        assert!((center.y - 0.6).abs() < 1e-9);
        assert!(guides.is_empty());
    }

    #[test]
    fn overlay_drag_preserves_pointer_motion_near_top_and_left_edges() {
        let rect = NormRect {
            x: -0.1,
            y: -0.05,
            w: 0.4,
            h: 0.3,
        };
        for canvas in [(800., 450.), (450., 800.), (500., 500.)] {
            let (center, guides) = overlay_drag_center(
                rect,
                canvas,
                (canvas.0 * 0.02, canvas.1 * 0.03),
                &SnapTargets::default(),
                true,
            );
            assert!((center.x - 0.12).abs() < 1e-9, "{center:?}");
            assert!((center.y - 0.13).abs() < 1e-9, "{center:?}");
            assert!(guides.is_empty());
        }
    }

    #[test]
    fn overlay_drag_clamps_the_center_at_every_frame_edge() {
        let rect = NormRect {
            x: 0.3,
            y: 0.35,
            w: 0.4,
            h: 0.3,
        };
        for (delta, expected) in [((-900., -1600.), 0.), ((900., 1600.), 1.)] {
            let (center, _) =
                overlay_drag_center(rect, (450., 800.), delta, &SnapTargets::default(), true);
            assert!((center.x - expected).abs() < 1e-9, "{center:?}");
            assert!((center.y - expected).abs() < 1e-9, "{center:?}");
        }
    }

    #[test]
    fn overlay_drag_applies_snapping_while_overhanging_the_frame() {
        let rect = NormRect {
            x: -0.09,
            y: -0.1,
            w: 0.2,
            h: 0.4,
        };
        let targets = build_snap_targets(&[], None);
        let (center, guides) = overlay_drag_center(rect, (450., 800.), (0., 0.), &targets, false);
        assert!(center.x.abs() < 1e-9, "{center:?}");
        assert!((center.y - 0.1).abs() < 1e-9, "{center:?}");
        assert!(guides.iter().any(|guide| guide.axis == GuideAxis::V));
    }

    #[test]
    fn the_display_clamp_lets_half_the_card_hang_out() {
        let rect = NormRect {
            x: 0.1,
            y: 0.1,
            w: 0.8,
            h: 0.8,
        };
        let targets = SnapTargets::default();
        // Drag a whole canvas width to the right: x wants 1.1, clamps to
        // 1 - 0.4 = 0.6, so the centre lands at 1.0 -- the card's left edge on
        // the frame's right edge.
        let (center, _) = display_drag_center(rect, (700., 394.), (700., 0.), &targets, true);
        assert!((center.x - 1.0).abs() < 1e-9);
        // ...and the other way, centre 0.
        let (center, _) = display_drag_center(rect, (700., 394.), (-700., 0.), &targets, true);
        assert!((center.x - 0.0).abs() < 1e-9);
    }

    /// The inverted-range arm of `clamp` is what the **camera**'s
    /// `clamp(x, 0, max(0, 1 - w))` hits when the element is wider than the
    /// frame. The display's own bounds are `[-w/2, 1 - w/2]`, which are a
    /// fixed span of 1 and therefore can never cross -- so the display clamp
    /// always pins rather than centres, however wide the card is.
    #[test]
    fn the_inverted_clamp_arm_centres_and_the_display_bounds_never_reach_it() {
        assert_eq!(clamp(5., 0.6, 0.2), 0.4);
        let rect = NormRect {
            x: -0.2,
            y: 0.1,
            w: 1.4,
            h: 0.8,
        };
        assert!(-rect.w / 2. <= 1. - rect.w / 2.);
        let targets = SnapTargets::default();
        let (center, _) = display_drag_center(rect, (700., 394.), (500., 0.), &targets, true);
        // 0.514 clamps to max = 1 - 0.7 = 0.3, so the centre lands at 1.0 --
        // the card's left edge on the frame's right edge, exactly as for a
        // narrow one.
        assert!((center.x - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_drag_snaps_to_the_frame_centre_and_reports_a_guide() {
        let rect = NormRect {
            x: 0.095,
            y: 0.1,
            w: 0.8,
            h: 0.8,
        };
        let targets = build_snap_targets(&[], None);
        // The rect's centre is at 0.495; the frame centre line is 0.005 away
        // and the threshold is 7/700 = 0.01, so it is inside.
        let (center, guides) = display_drag_center(rect, (700., 700.), (0., 0.), &targets, false);
        assert!((center.x - 0.5).abs() < 1e-9);
        // Two guides: the y centre was already exactly on the frame's, so it
        // snaps with a zero delta and draws its line too.
        assert_eq!(guides.len(), 2);
        let vertical = guides.iter().find(|g| g.axis == GuideAxis::V).unwrap();
        assert_eq!(vertical.kind, SnapLineKind::FrameCenter);
        // A full-frame line's guide spans the whole frame.
        assert_eq!((vertical.start, vertical.end), (0., 1.));
        assert!((center.y - 0.5).abs() < 1e-9);

        // Shift suppresses it entirely.
        let (center, guides) = display_drag_center(rect, (700., 700.), (0., 0.), &targets, true);
        assert!((center.x - 0.495).abs() < 1e-9);
        assert!(guides.is_empty());
    }

    #[test]
    fn centre_lines_win_ties_against_edges() {
        let lines = vec![
            SnapLine {
                pos: 0.5,
                kind: SnapLineKind::FrameCenter,
                reference: None,
            },
            SnapLine {
                pos: 0.52,
                kind: SnapLineKind::ElementEdge,
                reference: None,
            },
        ];
        // An anchor at 0.51 is equidistant. The centre's 0.15 bias wins.
        let (delta, line) = snap_axis(&[0.51], &lines, 0.05).unwrap();
        assert_eq!(line.kind, SnapLineKind::FrameCenter);
        assert!((delta - (-0.01)).abs() < 1e-9);
    }

    #[test]
    fn the_classic_camera_margin_is_50px_at_1080p() {
        let hd = layout(1920, 1080, [0., 0., 1920., 1080.]);
        let (mx, my) = classic_margin(&hd);
        assert!((mx - 50. / 1920.).abs() < 1e-9);
        assert!((my - 50. / 1080.).abs() < 1e-9);
        // It scales with the output height, so a 4K frame gets a 100px inset.
        let uhd = layout(3840, 2160, [0., 0., 3840., 2160.]);
        let (mx, _) = classic_margin(&uhd);
        assert!((mx - 100. / 3840.).abs() < 1e-9);
    }

    #[test]
    fn the_camera_clamp_keeps_the_card_fully_visible() {
        let rect = NormRect {
            x: 0.6,
            y: 0.6,
            w: 0.3,
            h: 0.3,
        };
        let targets = SnapTargets::default();
        let (center, _) = camera_drag_center(rect, (700., 394.), (700., 394.), &targets, true);
        assert!((center.x - 0.85).abs() < 1e-9);
        assert!((center.y - 0.85).abs() < 1e-9);
    }

    #[test]
    fn a_nudge_moves_one_canvas_pixel_and_ten_with_shift() {
        let rect = NormRect {
            x: 0.1,
            y: 0.1,
            w: 0.8,
            h: 0.8,
        };
        let center = display_nudge_center(rect, (700., 394.), (1., 0.), false);
        assert!((center.x - (0.5 + 1. / 700.)).abs() < 1e-9);
        let center = display_nudge_center(rect, (700., 394.), (0., 1.), true);
        assert!((center.y - (0.5 + 10. / 394.)).abs() < 1e-9);
    }

    #[test]
    fn an_element_edge_guide_spans_both_rects() {
        let other = NormRect {
            x: 0.2,
            y: 0.0,
            w: 0.2,
            h: 0.2,
        };
        let targets = build_snap_targets(&[other], None);
        // Left edges 0.001 apart, and every other anchor pair well outside the
        // threshold -- so the winning line is the other rect's own left edge
        // rather than a frame line.
        let moving = NormRect {
            x: 0.201,
            y: 0.6,
            w: 0.24,
            h: 0.1,
        };
        let (dx, dy, guides) = snap_moving_rect(moving, &targets, 0.01, 0.01);
        assert!((dx - (-0.001)).abs() < 1e-9);
        assert_eq!(dy, 0.);
        let guide = guides.iter().find(|g| g.axis == GuideAxis::V).unwrap();
        assert_eq!(guide.kind, SnapLineKind::ElementEdge);
        // From the other rect's top (0.0) to the moving rect's bottom (0.7).
        assert!((guide.start - 0.0).abs() < 1e-9);
        assert!((guide.end - 0.7).abs() < 1e-9);
    }

    fn caption_layout(width: u32, height: u32, bounds: [f32; 4], position: &str) -> FrameLayout {
        FrameLayout {
            caption: Some(cap_rendering::CaptionFrameBox::new(bounds, position)),
            ..layout(width, height, [0., 0., width as f32, height as f32])
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// A caption at a preset spot takes clicks where it is drawn, whatever
    /// manual centre is stored, so it can be picked up and moved.
    #[test]
    fn a_preset_caption_takes_clicks_where_it_is_drawn() {
        let bounds = [700., 870., 1220., 930.];
        for preset in [
            "top-left",
            "top-center",
            "top-right",
            "bottom-left",
            "bottom-center",
            "bottom-right",
        ] {
            let layout = caption_layout(1920, 1080, bounds, preset);
            let rect = caption_canvas_rect(&layout, Some(XY::new(0.5, 0.5))).unwrap();
            assert!(near(rect.x, 700. / 1920.));
            assert!(near(rect.y, 870. / 1080.));
        }
        assert_eq!(caption_canvas_rect(&layout(1920, 1080, bounds), None), None);
        let manual = caption_layout(1920, 1080, bounds, "manual");
        assert!(caption_canvas_rect(&manual, None).is_some());
        let empty = caption_layout(1920, 1080, [900., 900., 900., 900.], "manual");
        assert_eq!(caption_canvas_rect(&empty, None), None);
    }

    /// The hit box is the renderer's box size at the stored centre, so it
    /// covers the caption on screen and a click inside it lands.
    #[test]
    fn the_caption_hit_box_covers_the_drawn_caption() {
        let canvas = Bounds {
            origin: gpui::point(px(40.), px(20.)),
            size: gpui::size(px(960.), px(540.)),
        };
        let layout = caption_layout(1920, 1080, [576., 186., 1056., 246.], "manual");
        let rect = caption_canvas_rect(&layout, Some(XY::new(0.425, 0.2))).unwrap();
        assert!(near(rect.x, 576. / 1920.));
        assert!(near(rect.y, 186. / 1080.));
        assert!(near(rect.w, 480. / 1920.));
        assert!(near(rect.h, 60. / 1080.));
        assert!(rect_contains(
            canvas,
            rect,
            gpui::point(px(40. + 0.425 * 960.), px(20. + 0.2 * 540.))
        ));
        assert!(!rect_contains(
            canvas,
            rect,
            gpui::point(px(40. + 0.425 * 960.), px(20. + 0.5 * 540.))
        ));
    }

    /// Picking up a preset caption makes it Manual where it is drawn, and a
    /// caption with its own preset override gets that override switched too,
    /// so the one on screen is the one that moves.
    #[test]
    fn picking_up_a_caption_switches_it_and_its_override_to_manual() {
        let drawn = NormRect {
            x: 0.4,
            y: 0.8,
            w: 0.2,
            h: 0.1,
        };
        let mut project = cap_project::ProjectConfiguration {
            captions: Some(cap_project::CaptionsData::default()),
            ..Default::default()
        };
        project.captions.as_mut().unwrap().settings.position = "bottom-center".into();
        assert!(switch_captions_to_manual(&mut project, 1., drawn));
        let settings = &project.captions.as_ref().unwrap().settings;
        assert_eq!(settings.position, "manual");
        let centre = settings.manual_position.unwrap();
        assert!((centre.x - 0.5).abs() < 1e-6 && (centre.y - 0.85).abs() < 1e-6);
        // Already manual with nothing overridden: nothing to do.
        assert!(!switch_captions_to_manual(&mut project, 1., drawn));

        let mut timeline = cap_project::TimelineConfiguration {
            segments: Vec::new(),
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
        };
        timeline
            .caption_segments
            .push(cap_project::CaptionTrackSegment {
                projected_clip: None,
                display_offsets: None,
                cleared_word_times: Vec::new(),
                split_word_times: Vec::new(),
                id: "a".into(),
                start: 0.,
                end: 2.,
                text: "Hi".into(),
                words: Vec::new(),
                fade_duration_override: None,
                linger_duration_override: None,
                position_override: Some("top".into()),
                color_override: None,
                background_color_override: None,
                font_size_override: None,
            });
        project.timeline = Some(timeline);
        assert!(switch_captions_to_manual(&mut project, 1., drawn));
        let segment = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!(segment.position_override.as_deref(), Some("manual"));
        // A caption outside the playhead keeps its override.
        project.timeline.as_mut().unwrap().caption_segments[0].position_override =
            Some("top".into());
        assert!(!switch_captions_to_manual(&mut project, 5., drawn));
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0]
                .position_override
                .as_deref(),
            Some("top")
        );
    }

    /// A caption that has ended is still drawn while it fades out, so one
    /// picked up there is the one that moves. Past the fade nothing is
    /// drawn, and nothing changes.
    #[test]
    fn picking_up_a_fading_caption_switches_its_override_to_manual() {
        let drawn = NormRect {
            x: 0.4,
            y: 0.1,
            w: 0.2,
            h: 0.1,
        };
        let mut project: cap_project::ProjectConfiguration =
            serde_json::from_value(serde_json::json!({
                "timeline": { "segments": [], "zoomSegments": [] }
            }))
            .unwrap();
        let mut captions = cap_project::CaptionsData::default();
        captions.settings.position = "manual".into();
        captions.settings.fade_duration = 0.5;
        project.captions = Some(captions);
        project.timeline.as_mut().unwrap().caption_segments.push(
            cap_project::CaptionTrackSegment {
                projected_clip: None,
                display_offsets: None,
                cleared_word_times: Vec::new(),
                split_word_times: Vec::new(),
                id: "a".into(),
                start: 0.,
                end: 2.,
                text: "Hi".into(),
                words: Vec::new(),
                fade_duration_override: None,
                linger_duration_override: None,
                position_override: Some("top".into()),
                color_override: None,
                background_color_override: None,
                font_size_override: None,
            },
        );
        let placement = |project: &cap_project::ProjectConfiguration| {
            project.timeline.as_ref().unwrap().caption_segments[0]
                .position_override
                .clone()
        };
        assert!(!switch_captions_to_manual(&mut project, 2.6, drawn));
        assert_eq!(placement(&project).as_deref(), Some("top"));
        assert!(switch_captions_to_manual(&mut project, 2.2, drawn));
        assert_eq!(placement(&project).as_deref(), Some("manual"));
    }

    /// A corner drag grows the caption about its centre and keeps to the
    /// size slider's range.
    #[test]
    fn a_caption_corner_drag_scales_its_font_size() {
        // Dragging the bottom-right corner out by a quarter of each side
        // grows the box by half, as it grows about its centre: 40 becomes 60.
        assert_eq!(
            caption_resize_size(40, (400., 40.), (100., 10.), (1, 1), false),
            60
        );
        // The top-left corner pulled inward shrinks it.
        assert_eq!(
            caption_resize_size(40, (400., 40.), (100., 10.), (-1, -1), false),
            20
        );
        assert_eq!(
            caption_resize_size(40, (400., 40.), (-400., -40.), (1, 1), false),
            12
        );
        assert_eq!(
            caption_resize_size(90, (400., 40.), (400., 40.), (1, 1), false),
            100
        );
        // Pinned to the left margin, the box widens from that edge only:
        // its width grows by a quarter, its height (about its centre) by
        // half, so 40 becomes 55, where an unpinned box would reach 60.
        assert_eq!(
            caption_resize_size(40, (400., 40.), (100., 10.), (1, 1), true),
            55
        );
    }

    /// No stored centre is the renderer's bottom-centre fallback, and a
    /// centre near an edge is drawn pushed back inside the frame, in every
    /// aspect.
    #[test]
    fn the_caption_rect_follows_the_renderer_clamp() {
        let layout = caption_layout(1920, 1080, [700., 888., 1220., 948.], "manual");
        let rect = caption_canvas_rect(&layout, None).unwrap();
        assert!(near(rect.x + rect.w / 2., 0.5));
        assert!(near(rect.y + rect.h / 2., 0.85));

        for (width, height) in [(1920, 1080), (1080, 1920), (1080, 1080), (1440, 1080)] {
            let bounds = [0., 0., width as f32 * 0.4, height as f32 * 0.06];
            let layout = caption_layout(width, height, bounds, "manual");
            for spot in [XY::new(0., 0.), XY::new(1., 1.), XY::new(0.98, 0.01)] {
                let rect = caption_canvas_rect(&layout, Some(spot)).unwrap();
                assert!(rect.x >= 0. && rect.x + rect.w <= 1. + 1e-9);
                assert!(rect.y >= 0. && rect.y + rect.h <= 1. + 1e-9);
            }
        }
    }

    /// A caption drag snaps to the frame centre, the thirds and the safe
    /// margins, and shows the guide it snapped to.
    #[test]
    fn a_caption_drag_snaps_to_centre_thirds_and_safe_margins() {
        let targets = caption_snap_targets(&[]);
        let rect = NormRect {
            x: 0.1,
            y: 0.6,
            w: 0.3,
            h: 0.06,
        };
        let canvas = (960., 540.);

        let to_centre = (0.5 - 0.25 - 3. / 960.) * 960.;
        let (center, guides) = caption_drag_center(rect, canvas, (to_centre, 0.), &targets, false);
        assert!(near(center.x, 0.5));
        assert!(
            guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::V && guide.kind == SnapLineKind::FrameCenter)
        );

        let to_third = (2. / 3. - 0.63 + 4. / 540.) * 540.;
        let (center, guides) = caption_drag_center(rect, canvas, (0., to_third), &targets, false);
        assert!(near(center.y, 2. / 3.));
        assert!(
            guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::H && guide.kind == SnapLineKind::Third)
        );

        let to_margin = (0.05 - 0.1 + 2. / 960.) * 960.;
        let (center, guides) = caption_drag_center(rect, canvas, (to_margin, 0.), &targets, false);
        assert!(near(center.x - rect.w / 2., CAPTION_SAFE_MARGIN));
        assert!(
            guides
                .iter()
                .any(|guide| guide.axis == GuideAxis::V && guide.kind == SnapLineKind::Margin)
        );

        let (center, guides) = caption_drag_center(rect, canvas, (to_centre, 0.), &targets, true);
        assert!(near(center.x, 0.25 + to_centre / 960.));
        assert!(guides.is_empty());
    }

    /// The stored centre after a drag or a nudge is always the one drawn:
    /// the box cannot be pushed past an edge.
    #[test]
    fn a_caption_drag_and_nudge_keep_the_box_in_frame() {
        let rect = NormRect {
            x: 0.6,
            y: 0.9,
            w: 0.3,
            h: 0.06,
        };
        let targets = SnapTargets::default();
        let (center, _) = caption_drag_center(rect, (960., 540.), (900., 900.), &targets, true);
        assert!(near(center.x, 1. - 0.15));
        assert!(near(center.y, 1. - 0.03));
        let (center, _) = caption_drag_center(rect, (960., 540.), (-2000., -900.), &targets, true);
        assert!(near(center.x, 0.15));
        assert!(near(center.y, 0.03));

        let center = caption_nudge_center(rect, (960., 540.), (-1., 0.), false);
        assert!(near(center.x, 0.75 - 1. / 960.));
        let center = caption_nudge_center(rect, (960., 540.), (0., -1.), true);
        assert!(near(center.y, 0.93 - 10. / 540.));
        let flush = NormRect { x: 0.7, ..rect };
        let center = caption_nudge_center(flush, (960., 540.), (1., 0.), true);
        assert!(near(center.x, 0.85));
    }
}

fn rotate_point(point: (f64, f64), degrees: f64) -> (f64, f64) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (point.0 * cos - point.1 * sin, point.0 * sin + point.1 * cos)
}

fn image_corners(rect: NormRect, canvas: (f64, f64), rotation: f64) -> [(f64, f64); 4] {
    [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(x, y)| {
        let offset = rotate_point(
            (x * rect.w * canvas.0 / 2., y * rect.h * canvas.1 / 2.),
            rotation,
        );
        (
            (rect.x + rect.w / 2.) * canvas.0 + offset.0,
            (rect.y + rect.h / 2.) * canvas.1 + offset.1,
        )
    })
}

fn image_axis_bounds(rect: NormRect, canvas: (f64, f64), rotation: f64) -> NormRect {
    let corners = image_corners(rect, canvas, rotation);
    let min_x = corners
        .iter()
        .map(|point| point.0)
        .fold(f64::INFINITY, f64::min);
    let min_y = corners
        .iter()
        .map(|point| point.1)
        .fold(f64::INFINITY, f64::min);
    let max_x = corners
        .iter()
        .map(|point| point.0)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_y = corners
        .iter()
        .map(|point| point.1)
        .fold(f64::NEG_INFINITY, f64::max);
    NormRect {
        x: min_x / canvas.0,
        y: min_y / canvas.1,
        w: (max_x - min_x) / canvas.0,
        h: (max_y - min_y) / canvas.1,
    }
}

fn image_hit(rect: NormRect, canvas: (f64, f64), rotation: f64, point: (f64, f64)) -> bool {
    let local = rotate_point(
        (
            point.0 - (rect.x + rect.w / 2.) * canvas.0,
            point.1 - (rect.y + rect.h / 2.) * canvas.1,
        ),
        -rotation,
    );
    local.0.abs() <= rect.w * canvas.0 / 2. && local.1.abs() <= rect.h * canvas.1 / 2.
}

fn image_resize_rect(
    start: NormRect,
    canvas: (f64, f64),
    delta: (f64, f64),
    direction: (i8, i8),
    rotation: f64,
    lock_aspect: bool,
) -> NormRect {
    let delta = rotate_point(delta, -rotation);
    let width = start.w * canvas.0;
    let height = start.h * canvas.1;
    let mut next_width = (width + delta.0 * f64::from(direction.0)).max(canvas.0 * 0.01);
    let mut next_height = (height + delta.1 * f64::from(direction.1)).max(canvas.1 * 0.01);
    if lock_aspect && width > 0. && height > 0. {
        let sx = next_width / width;
        let sy = next_height / height;
        let scale = if (sx - 1.).abs() > (sy - 1.).abs() {
            sx
        } else {
            sy
        };
        let scale = scale
            .max(canvas.0 * 0.01 / width)
            .max(canvas.1 * 0.01 / height);
        next_width = width * scale;
        next_height = height * scale;
    }
    let offset = rotate_point(
        (
            (next_width - width) * f64::from(direction.0) / 2.,
            (next_height - height) * f64::from(direction.1) / 2.,
        ),
        rotation,
    );
    let w = next_width / canvas.0;
    let h = next_height / canvas.1;
    NormRect {
        x: start.x + start.w / 2. + offset.0 / canvas.0 - w / 2.,
        y: start.y + start.h / 2. + offset.1 / canvas.1 - h / 2.,
        w,
        h,
    }
}

impl EditorWindow {
    fn render_image_box(
        &self,
        index: usize,
        rect: NormRect,
        canvas: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element = CanvasSelection::Image(index);
        let rotation = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.image_segments.get(index))
            .map_or(0., |segment| f64::from(segment.rotation));
        let size = (f64::from(canvas.0), f64::from(canvas.1));
        let corners = image_corners(rect, size, rotation);
        let show = self.canvas_selection == Some(element) || self.hovered_canvas == Some(element);
        let color = Hsla::from(self.theme.blue_9);
        let mut layer = div()
            .id(element.element_id())
            .absolute()
            .inset_0()
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let Some(bounds) = this.canvas_bounds() else {
                    return;
                };
                let point = (
                    f64::from(f32::from(event.position.x - bounds.origin.x)),
                    f64::from(f32::from(event.position.y - bounds.origin.y)),
                );
                this.set_canvas_hover(element, image_hit(rect, size, rotation, point), cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let Some(bounds) = this.canvas_bounds() else {
                        return;
                    };
                    let point = (
                        f64::from(f32::from(event.position.x - bounds.origin.x)),
                        f64::from(f32::from(event.position.y - bounds.origin.y)),
                    );
                    if image_hit(rect, size, rotation, point) {
                        cx.stop_propagation();
                        this.begin_canvas_move(element, event, window, cx);
                    }
                }),
            );
        if show {
            layer = layer.child(
                gpui::canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        let mut path = gpui::PathBuilder::stroke(px(2.));
                        for (index, (x, y)) in corners.into_iter().enumerate() {
                            let point = gpui::point(
                                bounds.origin.x + px(x as f32),
                                bounds.origin.y + px(y as f32),
                            );
                            if index == 0 {
                                path.move_to(point);
                            } else {
                                path.line_to(point);
                            }
                        }
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
            for ((x, y), (dx, dy)) in corners
                .into_iter()
                .zip([(-1, -1), (1, -1), (1, 1), (-1, 1)])
            {
                layer = layer.child(
                    div()
                        .id(SharedString::from(format!(
                            "image-handle-{index}-{dx}-{dy}"
                        )))
                        .absolute()
                        .left(px(x as f32 - 6.))
                        .top(px(y as f32 - 6.))
                        .size(px(12.))
                        .rounded_full()
                        .border_1()
                        .border_color(gpui::white())
                        .bg(color)
                        .cursor(CursorStyle::ResizeUpLeftDownRight)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.begin_canvas_resize(element, dx, dy, event, window, cx);
                            }),
                        ),
                );
            }
        }
        layer.into_any_element()
    }
}

#[cfg(test)]
mod style_image_tests {
    use super::*;

    #[test]
    fn style_image_rotated_hit_excludes_empty_bounding_box_corners() {
        let rect = NormRect {
            x: 0.3,
            y: 0.35,
            w: 0.4,
            h: 0.3,
        };
        let canvas = (1200., 600.);
        let bounds = image_axis_bounds(rect, canvas, 45.);
        assert!(image_hit(rect, canvas, 45., (600., 300.)));
        assert!(!image_hit(
            rect,
            canvas,
            45.,
            (bounds.x * canvas.0, bounds.y * canvas.1)
        ));
    }

    #[test]
    fn style_image_rotated_resize_keeps_opposite_corner_and_aspect() {
        let start = NormRect {
            x: 0.3,
            y: 0.35,
            w: 0.4,
            h: 0.3,
        };
        let canvas = (1200., 600.);
        for rotation in [-135., 0., 35., 90.] {
            for (corner, direction) in [(0, (-1, -1)), (1, (1, -1)), (2, (1, 1)), (3, (-1, 1))] {
                let next = image_resize_rect(start, canvas, (80., 45.), direction, rotation, true);
                assert!((next.w / next.h - start.w / start.h).abs() < 1e-9);
                let opposite = (corner + 2) % 4;
                let before = image_corners(start, canvas, rotation)[opposite];
                let after = image_corners(next, canvas, rotation)[opposite];
                assert!((before.0 - after.0).abs() < 1e-8);
                assert!((before.1 - after.1).abs() < 1e-8);
                assert!(next.w > 0. && next.h > 0.);
            }
        }
    }
}
