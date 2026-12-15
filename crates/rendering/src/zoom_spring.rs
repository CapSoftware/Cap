//! Deterministic spring-simulated zoom transform timeline.
//!
//! Replaces both the duration-based easing state machine that used to live in
//! `zoom.rs` (spring_ease / spring_ease_out / instant_ease over
//! `ZOOM_DURATION`) and the cursor-following `ZoomFocusInterpolator` layer.
//!
//! Three channels — `amount` (zoom scale), `center` (2D framing center in
//! `SegmentBounds::from_amount_center` travel space) and `activity` (the 0/1
//! "any zoom active" step that drives camera scale-during-zoom) — are each
//! integrated by an analytic [`SpringMassDamperSimulation`] chasing
//! step-function targets, retargeted every 8 ms step with velocity always
//! carried across retargets. There are no fixed animation durations and no
//! boundary special-cases: segment starts/ends/re-aims are just target changes
//! the spring smooths through for continuous motion.
//!
//! The timeline lives in TIMELINE time. Cursor events are in RECORDING time,
//! so click-cluster construction and the "active cluster at time t" lookup map
//! through the project's [`TimelineConfiguration`] (identity when absent).
//!
//! Precompute is lazy (`ensure_precomputed_until`) and must happen in the same
//! mutable phase render loops already used for the focus interpolator; the
//! render hot path only calls [`ZoomTransformTimeline::sample`], which is an
//! index + lerp over the cached samples with no allocation and no locking.
//! The result is a pure function of (segments, cursor events, spring config),
//! so sequential playback and seeking produce bit-identical transforms, and
//! export matches playback by construction.

use std::sync::Arc;

use cap_project::{
    Crop, CursorEvents, ProjectConfiguration, ScreenMovementSpring, TextLayout,
    TimelineConfiguration, XY, ZoomMode, ZoomSegment, ZoomSide,
};

use crate::{
    CAMERA_PADDING, ProjectUniforms, RenderOptions, camera_bubble_size, compute_camera_position,
    scene::{InterpolatedScene, SceneSegmentsCursor},
    spring_mass_damper::{SpringMassDamperSimulation, SpringMassDamperSimulationConfig},
    zoom::{InterpolatedZoom, SegmentBounds},
};

/// Fixed precompute step (125 Hz), matching the sampling density the old
/// focus interpolator used.
const STEP_MS: f64 = 8.0;

/// Instant-animation segments snap all channels (no spring) while inside the
/// segment and within this window of its boundaries.
const INSTANT_SNAP_WINDOW_SECS: f64 = 0.1;

/// While the zoom amount is at (or within a hair of) identity the viewport
/// covers the whole frame regardless of the center, so the center channel is
/// free to track its target instantly — this pre-aims upcoming zooms so they
/// scale straight toward their focus. Any center jump while amount <= this
/// bound moves the viewport by at most (bound - 1) of the card: sub-pixel.
const CENTER_PREAIM_MAX_AMOUNT: f32 = 1.0005;

/// How an auto zoom picks what to frame from the cursor's movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FollowRule {
    /// Clusters fit 50% x 70% of the visible view; each frames the middle of
    /// its bounding box.
    BoxMiddle,
    /// Clusters fit 52% x 55% of the visible view; each frames where the
    /// cursor spent its time, so a pass across the box barely moves the view
    /// while a dwell pulls it over. Segments start on their first instant.
    TimeWeighted,
}

impl FollowRule {
    fn for_version(screen_motion_version: u32) -> Self {
        if screen_motion_version >= cap_project::SCREEN_MOTION_VERSION {
            Self::TimeWeighted
        } else {
            Self::BoxMiddle
        }
    }

    /// Whether a segment starting at `start` is not active yet, so that it
    /// can only be aimed at ahead of time. Each rule counts the first instant
    /// of a segment the way its lookup of the active segment does.
    fn not_yet_begun(self, timeline_secs: f64, start: f64) -> bool {
        match self {
            Self::BoxMiddle => timeline_secs <= start,
            Self::TimeWeighted => timeline_secs < start,
        }
    }

    /// Greedy cluster bounding-box limits, as a fraction of the visible
    /// zoomed viewport (width, height).
    fn cluster_ratios(self) -> (f64, f64) {
        match self {
            Self::BoxMiddle => (0.5, 0.7),
            Self::TimeWeighted => (0.52, 0.55),
        }
    }
}

/// How long the last cursor sample of a cluster nobody left counts for in
/// its time-weighted centre.
const LAST_SAMPLE_WEIGHT_MS: f64 = 100.0;

/// Fallback focus when a segment has no usable cursor data.
const FALLBACK_FOCUS: (f64, f64) = (0.5, 0.5);

/// Maps raw display-UV cursor coordinates into cropped-content UV space.
///
/// Cursor events are normalized to the FULL recorded display, but zoom
/// centers ([`SegmentBounds::from_amount_center`]) are proportions of the
/// rendered (cropped) content. Without this remap a cropped recording aims
/// its auto zoom at the wrong spot — and clustering dead-zone distances are
/// measured in the wrong scale. Identity when the recording is uncropped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorCropMap {
    /// Crop top-left in raw display UV.
    offset: XY<f64>,
    /// Crop size in raw display UV.
    scale: XY<f64>,
}

impl CursorCropMap {
    /// `None` when the crop covers the whole screen (identity) or when the
    /// inputs are degenerate.
    pub fn from_crop(crop: &Crop, screen_size: XY<u32>) -> Option<Self> {
        if screen_size.x == 0 || screen_size.y == 0 || crop.size.x == 0 || crop.size.y == 0 {
            return None;
        }
        if crop.position.x == 0
            && crop.position.y == 0
            && crop.size.x >= screen_size.x
            && crop.size.y >= screen_size.y
        {
            return None;
        }
        let screen = XY::new(f64::from(screen_size.x), f64::from(screen_size.y));
        Some(Self {
            offset: XY::new(
                f64::from(crop.position.x) / screen.x,
                f64::from(crop.position.y) / screen.y,
            ),
            scale: XY::new(
                f64::from(crop.size.x) / screen.x,
                f64::from(crop.size.y) / screen.y,
            ),
        })
    }

    /// Raw display UV -> content UV. Positions outside the crop map outside
    /// [0, 1]; consumers clamp at the point of use so movement into a
    /// cropped-away strip still aims the camera at that content edge.
    fn map(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (x - self.offset.x) / self.scale.x,
            (y - self.offset.y) / self.scale.y,
        )
    }
}

#[derive(PartialEq)]
struct TimedCursorCropMap {
    start: f64,
    end: f64,
    crop: Option<CursorCropMap>,
}

#[derive(PartialEq)]
struct CursorCropMaps {
    base: Option<CursorCropMap>,
    styles: Vec<TimedCursorCropMap>,
}

impl CursorCropMaps {
    fn from_project(project: &ProjectConfiguration, screen_size: XY<u32>) -> Self {
        let base = project
            .background
            .crop
            .as_ref()
            .and_then(|crop| CursorCropMap::from_crop(crop, screen_size));
        let mut maps = Self {
            base,
            styles: Vec::new(),
        };
        let Some(timeline) = &project.timeline else {
            return maps;
        };
        // Auto zooms read the pointer through these, and so does the wait
        // for the pointer between two zooms of any kind.
        if timeline.style_segments.is_empty() || timeline.zoom_segments.is_empty() {
            return maps;
        }

        let mut styles: Vec<_> = timeline
            .style_segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| {
                segment
                    .overrides
                    .background
                    .as_ref()
                    .filter(|_| segment.is_active_at(segment.start))
                    .map(|background| (index, segment, background))
            })
            .collect();
        styles.sort_unstable_by(|(left_index, left, _), (right_index, right, _)| {
            left.track
                .cmp(&right.track)
                .then_with(|| {
                    left.start
                        .partial_cmp(&right.start)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| left_index.cmp(right_index))
        });
        maps.styles = styles
            .into_iter()
            .map(|(_, segment, background)| TimedCursorCropMap {
                start: segment.start,
                end: segment.end,
                crop: background
                    .crop
                    .as_ref()
                    .and_then(|crop| CursorCropMap::from_crop(crop, screen_size)),
            })
            .collect();
        maps
    }
}

/// The part of the screen an auto zoom keeps its focus in so the camera
/// bubble does not cover it, piecewise over timeline time. Each entry is a
/// rect `[x0, y0, x1, y1]` in fractions of the display content rect; the
/// focus's on-screen position is scaled into it, so a centred focus lands in
/// its middle and focus near the content's edges still reaches them.
#[derive(Debug, Default, PartialEq)]
struct CameraClearance {
    starts: Vec<f64>,
    free: Vec<[f64; 4]>,
}

const WHOLE_SCREEN: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

impl CameraClearance {
    fn from_project(
        project: &ProjectConfiguration,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
    ) -> Option<Self> {
        let camera_size = camera_size.filter(|size| size.x > 0 && size.y > 0)?;
        if screen_size.x == 0
            || screen_size.y == 0
            || FollowRule::for_version(project.screen_motion_version) != FollowRule::TimeWeighted
        {
            return None;
        }
        let timeline = project.timeline.as_ref()?;
        if !timeline
            .zoom_segments
            .iter()
            .any(|segment| matches!(segment.mode, ZoomMode::Auto))
        {
            return None;
        }

        let mut breaks = vec![0.0];
        for scene in &timeline.scene_segments {
            breaks.extend([
                scene.start - scene.transition_in.max(0.0),
                scene.start,
                scene.end - scene.transition_out.max(0.0),
                scene.end,
            ]);
        }
        for style in &timeline.style_segments {
            if style.overrides.camera.is_some() || style.overrides.background.is_some() {
                breaks.extend([style.start, style.end]);
            }
        }
        for text in &timeline.text_segments {
            if text.enabled && text.layout != TextLayout::Overlay {
                breaks.extend([text.start, text.end]);
            }
        }
        breaks.retain(|time| time.is_finite() && *time >= 0.0);
        breaks.sort_by(f64::total_cmp);
        breaks.dedup();

        let options = RenderOptions {
            camera_size: Some(camera_size),
            screen_size,
            preserve_screen_alpha: false,
        };
        let mut clearance = Self::default();
        for (index, &start) in breaks.iter().enumerate() {
            // A fade's later state wins its whole span, so the focus starts
            // moving aside as the bubble appears and returns as it leaves.
            let probe = breaks
                .get(index + 1)
                .map_or(start + 1.0, |&end| start + (end - start) * 0.75);
            let free = camera_free_rect_at(project, &options, probe);
            if clearance.free.last() != Some(&free) {
                clearance.starts.push(start);
                clearance.free.push(free);
            }
        }
        clearance
            .free
            .iter()
            .any(|free| *free != WHOLE_SCREEN)
            .then_some(clearance)
    }

    fn free_at(&self, timeline_secs: f64) -> [f64; 4] {
        let index = self.starts.partition_point(|&start| start <= timeline_secs);
        index
            .checked_sub(1)
            .map_or(WHOLE_SCREEN, |index| self.free[index])
    }

    /// Moves a follow `center` so the focus lands inside the free rect.
    fn clear_center(
        &self,
        timeline_secs: f64,
        focus: (f64, f64),
        center: (f64, f64),
        amount: f64,
    ) -> (f64, f64) {
        let free = self.free_at(timeline_secs);
        let axis = |focus: f64, center: f64, lo: f64, hi: f64| {
            let on_screen = focus * amount - center * (amount - 1.0);
            let cleared = lo + on_screen * (hi - lo);
            (center + (on_screen - cleared) / (amount - 1.0)).clamp(0.0, 1.0)
        };
        (
            axis(focus.0, center.0, free[0], free[2]),
            axis(focus.1, center.1, free[1], free[3]),
        )
    }
}

/// The free rect at `time`: the whole screen unless the camera bubble sits
/// over the screen then.
fn camera_free_rect_at(
    project: &ProjectConfiguration,
    options: &RenderOptions,
    time: f64,
) -> [f64; 4] {
    let none = WHOLE_SCREEN;
    let styled = project.style_at(time);
    if styled.camera.hide {
        return none;
    }
    let timeline = project.timeline.as_ref();
    let scene = InterpolatedScene::new(SceneSegmentsCursor::new(
        time,
        timeline.map_or(&[], |timeline| timeline.scene_segments.as_slice()),
    ));
    if scene.regular_camera_transition_opacity() < 0.5 || scene.split_factor >= 0.5 {
        return none;
    }
    if timeline.is_some_and(|timeline| {
        crate::takeover::InterpolatedTakeover::sample(time, &timeline.text_segments).is_some()
    }) {
        return none;
    }
    let Some(camera_size) = options.camera_size else {
        return none;
    };

    let (base_w, base_h) = ProjectUniforms::get_base_size(options, project);
    let resolution_base = XY::new(base_w, base_h);
    let output_size = ProjectUniforms::get_output_size(options, project, resolution_base);
    let layout = ProjectUniforms::styled_or_base_display_layout(
        options,
        project,
        styled.as_ref(),
        output_size,
        resolution_base,
        options.screen_size,
    );
    let output = [output_size.0 as f32, output_size.1 as f32];
    let camera_padding = CAMERA_PADDING * output[1] / 1080.0;
    let scale =
        styled.camera.size / 100.0 * styled.camera.scale_during_zoom * scene.camera_scale as f32;
    let size = camera_bubble_size(
        styled.camera.shape,
        [camera_size.x as f32, camera_size.y as f32],
        output[0].min(output[1]),
        scale,
        camera_padding,
    );
    let position = compute_camera_position(&styled.camera, output, size, camera_padding);

    let area = [
        layout.content_offset.x.max(0.0),
        layout.content_offset.y.max(0.0),
        (layout.content_offset.x + layout.content_size.x).min(f64::from(output[0])),
        (layout.content_offset.y + layout.content_size.y).min(f64::from(output[1])),
    ];
    let camera = [
        f64::from(position[0]),
        f64::from(position[1]),
        f64::from(position[0] + size[0]),
        f64::from(position[1] + size[1]),
    ];
    let Some(free) = free_strip(area, camera, f64::from(camera_padding)) else {
        return none;
    };
    let size = XY::new(
        layout.content_size.x.max(1.0),
        layout.content_size.y.max(1.0),
    );
    let offset = layout.content_offset;
    let frees_x = free[0] != area[0] || free[2] != area[2];
    if frees_x {
        [
            (free[0] - offset.x) / size.x,
            0.0,
            (free[2] - offset.x) / size.x,
            1.0,
        ]
    } else {
        [
            0.0,
            (free[1] - offset.y) / size.y,
            1.0,
            (free[3] - offset.y) / size.y,
        ]
    }
}

/// The largest strip of `area` left of, right of, above or below `camera`
/// grown by `margin`, or `None` when the camera misses the area (or covers
/// all of it).
fn free_strip(area: [f64; 4], camera: [f64; 4], margin: f64) -> Option<[f64; 4]> {
    let camera = [
        camera[0] - margin,
        camera[1] - margin,
        camera[2] + margin,
        camera[3] + margin,
    ];
    let (width, height) = (area[2] - area[0], area[3] - area[1]);
    if !(width > 0.0 && height > 0.0)
        || camera[0] >= area[2]
        || camera[2] <= area[0]
        || camera[1] >= area[3]
        || camera[3] <= area[1]
    {
        return None;
    }
    let strips = [
        (
            (camera[0] - area[0]) * height,
            [area[0], area[1], camera[0], area[3]],
        ),
        (
            (area[2] - camera[2]) * height,
            [camera[2], area[1], area[2], area[3]],
        ),
        (
            (camera[1] - area[1]) * width,
            [area[0], area[1], area[2], camera[1]],
        ),
        (
            (area[3] - camera[3]) * width,
            [area[0], camera[3], area[2], area[3]],
        ),
    ];
    strips
        .into_iter()
        .filter(|(size, _)| *size > 0.0)
        .fold(None::<(f64, [f64; 4])>, |best, strip| match best {
            Some(best) if best.0 >= strip.0 => Some(best),
            _ => Some(strip),
        })
        .map(|(_, strip)| strip)
}

struct ClusterCenters {
    clusters: Vec<ClickCluster>,
    time_ordered: bool,
}

impl ClusterCenters {
    fn new(clusters: Vec<ClickCluster>) -> Self {
        let time_ordered =
            clusters.is_sorted_by(|left, right| left.start_time_ms <= right.start_time_ms);
        Self {
            clusters,
            time_ordered,
        }
    }

    fn center_at(&self, time_ms: f64) -> Option<(f64, f64)> {
        if self.time_ordered {
            let through_time = self
                .clusters
                .partition_point(|cluster| cluster.start_time_ms <= time_ms);
            self.clusters.get(through_time.saturating_sub(1))
        } else {
            self.clusters
                .iter()
                .rev()
                .find(|cluster| cluster.start_time_ms <= time_ms)
                .or_else(|| self.clusters.first())
        }
        .map(ClickCluster::center)
    }
}

struct CroppedClusters {
    crop: Option<CursorCropMap>,
    clusters: ClusterCenters,
}

struct TimedClusterVariant {
    start: f64,
    end: f64,
    variant: usize,
}

enum ZoomClusters {
    Static(ClusterCenters),
    Styled {
        variants: Vec<CroppedClusters>,
        styles: Vec<TimedClusterVariant>,
    },
}

impl ZoomClusters {
    fn new(
        cursor_events: &CursorEvents,
        moves_time_ordered: bool,
        recording_start: f64,
        recording_end: f64,
        segment: &ZoomSegment,
        crops: &CursorCropMaps,
        rule: FollowRule,
    ) -> Self {
        let build = |crop| {
            ClusterCenters::new(build_clusters(
                cursor_events,
                moves_time_ordered,
                recording_start,
                recording_end,
                segment.amount,
                crop,
                rule,
            ))
        };
        let base = build(crops.base);
        let overlaps =
            |style: &&TimedCursorCropMap| style.start <= segment.end && style.end > segment.start;
        if !crops
            .styles
            .iter()
            .filter(overlaps)
            .any(|style| style.crop != crops.base)
        {
            return Self::Static(base);
        }

        let mut variants = vec![CroppedClusters {
            crop: crops.base,
            clusters: base,
        }];
        let styles = crops
            .styles
            .iter()
            .filter(overlaps)
            .map(|style| {
                let variant = variants
                    .iter()
                    .position(|variant| variant.crop == style.crop)
                    .unwrap_or_else(|| {
                        let index = variants.len();
                        variants.push(CroppedClusters {
                            crop: style.crop,
                            clusters: build(style.crop),
                        });
                        index
                    });
                TimedClusterVariant {
                    start: style.start,
                    end: style.end,
                    variant,
                }
            })
            .collect();
        Self::Styled { variants, styles }
    }

    fn center_at(&self, timeline_secs: f64, recording_ms: f64) -> Option<(f64, f64)> {
        let clusters = match self {
            Self::Static(clusters) => clusters,
            Self::Styled { variants, styles } => {
                let variant = styles
                    .iter()
                    .rev()
                    .find(|style| timeline_secs >= style.start && timeline_secs < style.end)
                    .map_or(0, |style| style.variant);
                &variants[variant].clusters
            }
        };
        clusters.center_at(recording_ms)
    }
}

#[derive(Debug)]
pub(crate) struct ClickCluster {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
    start_time_ms: f64,
    last_time_ms: f64,
    /// Latest sample, weighted once the next one (or the cluster's end) says
    /// how long the cursor stayed there.
    last_x: f64,
    last_y: f64,
    /// Time-weighted centre, set by [`Self::finish`] under
    /// [`FollowRule::TimeWeighted`].
    weighted_center: Option<(f64, f64)>,
    weight_ms: f64,
    weighted_x: f64,
    weighted_y: f64,
}

impl ClickCluster {
    fn new(x: f64, y: f64, time_ms: f64) -> Self {
        Self {
            min_x: x,
            max_x: x,
            min_y: y,
            max_y: y,
            start_time_ms: time_ms,
            last_time_ms: time_ms,
            last_x: x,
            last_y: y,
            weighted_center: None,
            weight_ms: 0.0,
            weighted_x: 0.0,
            weighted_y: 0.0,
        }
    }

    /// Counts the latest sample for as long as the cursor stayed on it.
    fn weigh_last(&mut self, until_ms: f64) {
        let weight = (until_ms - self.last_time_ms).max(0.0);
        self.weight_ms += weight;
        self.weighted_x += self.last_x * weight;
        self.weighted_y += self.last_y * weight;
    }

    /// Closes the cluster at `end_ms` (when the next one starts, or a short
    /// hold after its last sample) and fixes its time-weighted centre.
    fn finish(&mut self, end_ms: f64) {
        self.weigh_last(end_ms);
        let center = if self.weight_ms > 0.0 {
            (
                self.weighted_x / self.weight_ms,
                self.weighted_y / self.weight_ms,
            )
        } else {
            (self.last_x, self.last_y)
        };
        self.weighted_center = (center.0.is_finite() && center.1.is_finite()).then_some(center);
    }

    fn can_add(&self, x: f64, y: f64, max_w: f64, max_h: f64) -> bool {
        let new_w = self.max_x.max(x) - self.min_x.min(x);
        let new_h = self.max_y.max(y) - self.min_y.min(y);
        new_w <= max_w && new_h <= max_h
    }

    fn add(&mut self, x: f64, y: f64, time_ms: f64) {
        self.weigh_last(time_ms);
        self.min_x = self.min_x.min(x);
        self.max_x = self.max_x.max(x);
        self.min_y = self.min_y.min(y);
        self.max_y = self.max_y.max(y);
        self.last_time_ms = time_ms;
        self.last_x = x;
        self.last_y = y;
    }

    fn center(&self) -> (f64, f64) {
        self.weighted_center.unwrap_or((
            (self.min_x + self.max_x) / 2.0,
            (self.min_y + self.max_y) / 2.0,
        ))
    }
}

/// Greedily clusters ALL mouse movement inside a segment's RECORDING-time
/// range into bounding boxes limited to a fraction of the visible zoomed
/// viewport. Every move participates — not just clicks — so the camera
/// re-aims whenever the cursor travels outside the current cluster's
/// dead-zone box (hovering into a corner pans the view there even without a
/// click). Click positions are inherently part of the move stream, so they
/// need no separate pass.
pub(crate) fn build_clusters(
    cursor_events: &CursorEvents,
    moves_time_ordered: bool,
    segment_start_secs: f64,
    segment_end_secs: f64,
    zoom_amount: f64,
    crop: Option<CursorCropMap>,
    rule: FollowRule,
) -> Vec<ClickCluster> {
    let start_ms = segment_start_secs * 1000.0;
    let end_ms = segment_end_secs * 1000.0;
    let (width_ratio, height_ratio) = rule.cluster_ratios();
    let cluster_w = width_ratio / zoom_amount.max(1.0);
    let cluster_h = height_ratio / zoom_amount.max(1.0);
    let time_weighted = rule == FollowRule::TimeWeighted;
    // Clustering happens in CONTENT UV space: dead-zone box limits are
    // fractions of the visible (cropped) viewport, so raw display UVs must be
    // remapped before distances mean what the constants say they mean.
    let map_uv = |x: f64, y: f64| crop.map_or((x, y), |c| c.map(x, y));

    // Non-finite coordinates (corrupted files, synthetic event generators)
    // must never reach the cluster math: NaN propagates through min/max and
    // clamp, which would poison the spring targets for the whole timeline.
    let finite = |m: &&cap_project::CursorMoveEvent| {
        !m.is_visibility_break() && m.x.is_finite() && m.y.is_finite() && m.time_ms.is_finite()
    };

    // The narrowed slices only drop moves the filters below would reject, so
    // the filters stay and NaN bounds still match a full scan.
    let moves = cursor_events.moves.as_slice();
    let (range_moves, moves_until_start, moves_from_start) = if moves_time_ordered {
        let from_start = moves.partition_point(|m| m.time_ms < start_ms);
        let through_end = moves
            .partition_point(|m| m.time_ms <= end_ms)
            .max(from_start);
        let through_start = moves.partition_point(|m| m.time_ms <= start_ms);
        (
            &moves[from_start..through_end],
            &moves[..through_start],
            &moves[from_start..],
        )
    } else {
        (moves, moves, moves)
    };

    let events_in_range: Vec<&cap_project::CursorMoveEvent> = range_moves
        .iter()
        .filter(finite)
        .filter(|m| m.time_ms >= start_ms && m.time_ms <= end_ms)
        .collect();

    let previous = moves_until_start
        .iter()
        .filter(finite)
        .rev()
        .find(|m| m.time_ms <= start_ms);

    if events_in_range.is_empty() {
        let fallback = previous.or_else(|| {
            moves_from_start
                .iter()
                .filter(finite)
                .find(|m| m.time_ms >= start_ms)
        });

        if let Some(evt) = fallback {
            let (x, y) = map_uv(evt.x, evt.y);
            let mut cluster = ClickCluster::new(x, y, evt.time_ms);
            if time_weighted {
                cluster.finish(evt.time_ms + LAST_SAMPLE_WEIGHT_MS);
            }
            return vec![cluster];
        }
        return vec![];
    }

    let mut events = previous
        .filter(|_| events_in_range[0].time_ms > start_ms)
        .into_iter()
        .chain(events_in_range);
    let mut clusters = Vec::new();
    let first = events.next().unwrap();
    let (first_x, first_y) = map_uv(first.x, first.y);
    // Under the time-weighted rule a position held from before the segment
    // counts from the segment's start, not from whenever it was reached.
    let first_time = if time_weighted {
        first.time_ms.max(start_ms - 1.0)
    } else {
        first.time_ms
    };
    let mut current = ClickCluster::new(first_x, first_y, first_time);

    for evt in events {
        let (x, y) = map_uv(evt.x, evt.y);
        if current.can_add(x, y, cluster_w, cluster_h) {
            current.add(x, y, evt.time_ms);
        } else {
            if time_weighted {
                current.finish(evt.time_ms);
            }
            clusters.push(current);
            current = ClickCluster::new(x, y, evt.time_ms);
        }
    }
    if time_weighted {
        current.finish(current.last_time_ms + LAST_SAMPLE_WEIGHT_MS);
    }
    clusters.push(current);

    clusters
}

/// One entry of the timeline-time -> recording-time mapping derived from
/// [`TimelineConfiguration::get_segment_time`]'s accumulation logic.
#[derive(Clone, Copy, PartialEq)]
struct TimeMapSegment {
    timeline_start: f64,
    timeline_end: f64,
    recording_start: f64,
    recording_end: f64,
    timescale: f64,
    recording_clip: u32,
}

fn build_time_map(timeline: Option<&TimelineConfiguration>) -> Vec<TimeMapSegment> {
    let Some(timeline) = timeline else {
        return Vec::new();
    };

    let mut map = Vec::with_capacity(timeline.segments.len());
    let mut accum = 0.0;
    for (segment_index, segment) in timeline.segments.iter().enumerate() {
        if !timeline.transitions.is_empty() {
            accum -= timeline
                .effective_transition(segment_index)
                .map_or(0.0, |transition| transition.duration);
        }
        let duration = segment.duration();
        if !duration.is_finite() || duration <= 0.0 {
            continue;
        }
        map.push(TimeMapSegment {
            timeline_start: accum,
            timeline_end: accum + duration,
            recording_start: segment.start,
            recording_end: segment.end,
            timescale: segment.timescale,
            recording_clip: segment.recording_clip,
        });
        accum += duration;
    }

    let holds = timeline.hold_windows();
    if holds.is_empty() {
        return map;
    }

    // Fullscreen text segments pause the recording clock: re-express the map
    // in held-output time, splitting entries at each hold and inserting a
    // timescale-0 (frozen) span so cursor-driven zoom aiming stays aligned
    // with what the display actually shows.
    let mut out = Vec::with_capacity(map.len() + holds.len());
    let mut hold_idx = 0usize;
    let mut shift = 0.0;
    for segment in map {
        let mut piece_start_out = segment.timeline_start + shift;
        let mut piece_start_rec = segment.recording_start;
        let mut remaining = segment.timeline_end - segment.timeline_start;
        while hold_idx < holds.len() {
            let (hold_start, hold_end) = holds[hold_idx];
            if hold_start >= piece_start_out + remaining {
                break;
            }
            if hold_start > piece_start_out {
                let len = hold_start - piece_start_out;
                out.push(TimeMapSegment {
                    timeline_start: piece_start_out,
                    timeline_end: hold_start,
                    recording_start: piece_start_rec,
                    recording_end: piece_start_rec + len * segment.timescale,
                    timescale: segment.timescale,
                    recording_clip: segment.recording_clip,
                });
                piece_start_rec += len * segment.timescale;
                remaining -= len;
                piece_start_out = hold_start;
            }
            let hold_len = hold_end - hold_start;
            out.push(TimeMapSegment {
                timeline_start: piece_start_out,
                timeline_end: piece_start_out + hold_len,
                recording_start: piece_start_rec,
                recording_end: piece_start_rec,
                timescale: 0.0,
                recording_clip: segment.recording_clip,
            });
            piece_start_out += hold_len;
            shift += hold_len;
            hold_idx += 1;
        }
        if remaining > 0.0 {
            out.push(TimeMapSegment {
                timeline_start: piece_start_out,
                timeline_end: piece_start_out + remaining,
                recording_start: piece_start_rec,
                recording_end: segment.recording_end,
                timescale: segment.timescale,
                recording_clip: segment.recording_clip,
            });
        }
    }
    out
}

fn ordered_time_map(map: &[TimeMapSegment]) -> bool {
    map.iter()
        .all(|segment| segment.timeline_start.is_finite() && segment.timeline_end.is_finite())
        && map.windows(2).all(|pair| {
            pair[0].timeline_start <= pair[1].timeline_start
                && pair[0].timeline_end <= pair[1].timeline_end
        })
}

fn time_map_at(map: &[TimeMapSegment], time: f64, ordered: bool) -> &[TimeMapSegment] {
    if !ordered || !time.is_finite() {
        return map;
    }
    let first = map.partition_point(|segment| segment.timeline_end <= time);
    let end = map.partition_point(|segment| segment.timeline_start <= time);
    if first < end && time > map[first].timeline_start {
        &map[first..end]
    } else {
        map
    }
}

/// Maps a timeline timestamp to recording seconds. Identity when no timeline
/// is configured; clamps to the nearest edit boundary outside the timeline.
fn map_timeline_to_recording_secs(
    map: &[TimeMapSegment],
    timeline_secs: f64,
    recording_clip: Option<u32>,
    prefer_outgoing: bool,
) -> f64 {
    let Some(first) = map.first() else {
        return timeline_secs;
    };

    if timeline_secs <= first.timeline_start {
        return first.recording_start;
    }

    let contains = |segment: &&TimeMapSegment| {
        timeline_secs >= segment.timeline_start && timeline_secs < segment.timeline_end
    };
    let segment = recording_clip
        .and_then(|recording_clip| {
            if prefer_outgoing {
                map.iter()
                    .filter(contains)
                    .find(|segment| segment.recording_clip == recording_clip)
            } else {
                map.iter()
                    .rev()
                    .filter(contains)
                    .find(|segment| segment.recording_clip == recording_clip)
            }
        })
        .or_else(|| map.iter().rev().find(contains));
    if let Some(segment) = segment {
        return segment.recording_start
            + (timeline_secs - segment.timeline_start) * segment.timescale;
    }

    let last = map.last().expect("map is non-empty");
    last.recording_start + (last.timeline_end - last.timeline_start) * last.timescale
}

fn cursor_events_across_cut(
    time_map: &[TimeMapSegment],
    segment: &ZoomSegment,
    recording_clip: Option<u32>,
    cursor_events: &CursorEvents,
) -> Option<(CursorEvents, f64, f64)> {
    // A zoom ending exactly at a cut maps its end into the incoming range, so
    // the span starting there still counts as a cut even though it adds no time.
    let spans: Vec<_> = time_map
        .iter()
        .filter(|span| span.timeline_start <= segment.end && span.timeline_end > segment.start)
        .collect();
    let continues = |span: &TimeMapSegment, next: &TimeMapSegment| {
        span.recording_clip == next.recording_clip && span.recording_end == next.recording_start
    };
    if spans.windows(2).all(|pair| continues(pair[0], pair[1])) {
        return None;
    }
    let ranges: Vec<_> = spans
        .iter()
        .enumerate()
        .filter(|(_, span)| {
            span.timeline_start < segment.end
                && recording_clip.is_none_or(|clip| span.recording_clip == clip)
        })
        .map(|(index, span)| {
            let to_recording_ms = |timeline_secs: f64| {
                (span.recording_start + (timeline_secs - span.timeline_start) * span.timescale)
                    * 1000.0
            };
            (
                to_recording_ms(segment.start.max(span.timeline_start)),
                to_recording_ms(segment.end.min(span.timeline_end)),
                // The end is inclusive unless it is the cut-out instant.
                segment.end < span.timeline_end
                    || spans
                        .get(index + 1)
                        .is_some_and(|next| continues(span, next)),
            )
        })
        .collect();
    if ranges.is_empty() {
        return None;
    }
    let recording_start = ranges
        .iter()
        .map(|range| range.0)
        .fold(f64::INFINITY, f64::min)
        / 1000.0;
    let recording_end = ranges
        .iter()
        .map(|range| range.1)
        .fold(f64::NEG_INFINITY, f64::max)
        / 1000.0;
    let finite_moves = cursor_events
        .moves
        .iter()
        .filter(|event| event.x.is_finite() && event.y.is_finite() && event.time_ms.is_finite());
    // The cursor shown when a kept range starts is the last position at or
    // before it, even if that move was cut out.
    let carried = ranges.iter().filter_map(|&(start_ms, ..)| {
        finite_moves
            .clone()
            .filter(|event| event.time_ms <= start_ms)
            .max_by(|a, b| a.time_ms.total_cmp(&b.time_ms))
            .map(|event| cap_project::CursorMoveEvent {
                time_ms: start_ms,
                ..event.clone()
            })
    });
    let mut moves: Vec<_> = finite_moves
        .clone()
        .filter(|event| {
            ranges.iter().any(|&(start_ms, end_ms, closed)| {
                event.time_ms > start_ms
                    && (event.time_ms < end_ms || closed && event.time_ms == end_ms)
            })
        })
        .cloned()
        .chain(carried)
        .collect();
    moves.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
    Some((
        CursorEvents {
            moves,
            clicks: Vec::new(),
        },
        recording_start,
        recording_end,
    ))
}

/// One precomputed step. Sample times are implicit: `samples[i]` is the state
/// at `i * STEP_MS`, so lookup is pure index math.
#[derive(Clone, Copy, Debug)]
struct TimelineSample {
    amount: f32,
    center: XY<f32>,
    activity: f32,
    snapped: bool,
}

struct PrecomputeState {
    /// 2D framing center in `from_amount_center` travel space.
    center_sim: SpringMassDamperSimulation,
    /// x = zoom amount, y = zoom activity (0/1 step -> smooth camera driver).
    aux_sim: SpringMassDamperSimulation,
    /// Last center target while a segment was active. Held during zoom-out so
    /// the outgoing framing stays anchored instead of re-aiming mid-flight.
    held_center_target: XY<f32>,
    /// `None` unless a zoom has an in or out speed of its own or cuts on one
    /// side. Without it every step is the arithmetic from before zoom speeds
    /// existed, so those projects keep their exact samples.
    pace: Option<Pace>,
}

struct StepTargets {
    amount: f32,
    center: XY<f32>,
    activity: f32,
    /// The segment aimed at: the active one, or the one the camera is led
    /// into ahead of its start.
    segment: Option<usize>,
    snap: bool,
}

/// How the camera moves into and out of one zoom segment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SegmentTransition {
    /// Time multiplier of the move into the segment, from the full frame or
    /// from another segment.
    into: f32,
    /// Time multiplier once the segment has ended, until another is aimed at.
    after: f32,
    /// From this time on, a slower zoom about to start takes the gap over at
    /// `yield_rate`; never, when the next zoom is no slower or takes over in
    /// one move.
    yield_secs: f64,
    yield_rate: f32,
    cut_in: bool,
    cut_out: bool,
    /// How far ahead of its start the camera begins moving to the segment:
    /// an early zoom's lead, or the part of the gap after a zoom too close
    /// for a rest between the two that the pointer has left that zoom's
    /// picture for. Negative for a segment never moved to ahead of its start.
    lead_secs: f64,
    /// How far ahead of its start the zoom before it is kept on screen after
    /// ending, until the camera moves on: the gap between two zooms too close
    /// for a rest. Negative when nothing is kept.
    hold_secs: f64,
    /// When the segment itself begins: before it, the segment can only be
    /// aimed at ahead of its start.
    start: f64,
}

fn requests_pacing(segment: &ZoomSegment) -> bool {
    !segment.cuts_both_sides()
        && [ZoomSide::In, ZoomSide::Out]
            .into_iter()
            .any(|side| segment.cuts(side) || segment.transition_speed(side) != 1.0)
}

#[cfg(test)]
thread_local! {
    /// Runs the step without the cut an instant out makes under a lead-in, so
    /// a test can show that nothing else depends on it.
    static WITHOUT_CUT_OUT_UNDER_LEAD: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

struct Pace {
    /// The part of the framing centre that is a move from one segment's
    /// framing to the next. `center_sim` keeps following its own target at
    /// normal speed and the shown centre is the two added: the springs are
    /// linear, so the sum is the move one spring would make, with only the
    /// move between framings retimed and nothing to switch once it lands.
    pan_sim: SpringMassDamperSimulation,
    /// Time multiplier `aux_sim` and `pan_sim` ran at on the previous step.
    rate: f32,
    /// Multiplier wanted while no segment is aimed at, and the slower one it
    /// gives way to from `gap_yield_secs` on.
    gap_rate: f32,
    gap_yield_secs: f64,
    gap_yield_rate: f32,
    /// Segment aimed at on the previous step.
    segment: Option<usize>,
    /// Most the rate may grow or shrink by in one step.
    slew: f32,
    follow: FollowRule,
}

impl Pace {
    /// A rate change that moves the on-screen velocity by less than this, in
    /// units per second, is taken in one step: a zoom starting from rest runs
    /// at its own speed from its first step.
    const UNSEEN_VELOCITY_CHANGE: f32 = 0.01;

    fn new(
        config: SpringMassDamperSimulationConfig,
        segment: Option<usize>,
        transitions: &[SegmentTransition],
        follow: FollowRule,
    ) -> Self {
        let rate = segment.map_or(1.0, |index| transitions[index].into);
        // The spring's own rate of change per step. A rate that follows it
        // changes the on-screen velocity no faster than the spring itself
        // does, so a hand-over between speeds reads as part of the motion.
        let slew =
            ((config.tension / config.mass.max(0.001)).sqrt() * (STEP_MS / 1000.0) as f32).exp();
        let mut pace = Self {
            pan_sim: SpringMassDamperSimulation::new(config),
            rate,
            gap_rate: 1.0,
            gap_yield_secs: f64::INFINITY,
            gap_yield_rate: 1.0,
            segment,
            slew: if slew.is_finite() && slew > 1.0 {
                slew
            } else {
                f32::INFINITY
            },
            follow,
        };
        if let Some(index) = segment {
            pace.leave_at(&transitions[index]);
        }
        pace
    }

    fn leave_at(&mut self, transition: &SegmentTransition) {
        self.gap_rate = transition.after;
        self.gap_yield_secs = transition.yield_secs;
        self.gap_yield_rate = transition.yield_rate;
    }

    /// Advances the springs by one step. Returns whether the step was a cut.
    // Out of line: a project without speeds never gets here, and inlined
    // this only widens the step such a project runs.
    #[inline(never)]
    fn advance(
        &mut self,
        center_sim: &mut SpringMassDamperSimulation,
        aux_sim: &mut SpringMassDamperSimulation,
        targets: &StepTargets,
        transitions: &[SegmentTransition],
        timeline_secs: f64,
    ) -> bool {
        let previous = std::mem::replace(&mut self.segment, targets.segment);
        let changed = previous != targets.segment;
        let wanted = match targets.segment {
            Some(index) => {
                self.leave_at(&transitions[index]);
                transitions[index].into
            }
            None if timeline_secs >= self.gap_yield_secs => self.gap_yield_rate,
            None => self.gap_rate,
        };
        let still = XY::new(0.0, 0.0);

        // A zoom that cuts on its way out cuts even when an early zoom
        // already aims at the next segment, which would otherwise take it
        // over as one eased move: the picture goes to the full frame and the
        // next zoom moves in from there at its own speed.
        let follow = self.follow;
        let cuts_out_under_lead = changed
            && previous.is_some_and(|left| transitions[left].cut_out)
            && targets.segment.is_some_and(|aimed_at| {
                follow.not_yet_begun(timeline_secs, transitions[aimed_at].start)
            });
        #[cfg(test)]
        let cuts_out_under_lead =
            cuts_out_under_lead && !WITHOUT_CUT_OUT_UNDER_LEAD.with(std::cell::Cell::get);
        if cuts_out_under_lead {
            center_sim.set_target_position(targets.center);
            center_sim.set_position(targets.center);
            center_sim.set_velocity(still);
            aux_sim.set_target_position(XY::new(targets.amount, targets.activity));
            aux_sim.set_position(XY::new(1.0, 0.0));
            aux_sim.set_velocity(still);
            self.pan_sim.set_position(still);
            self.pan_sim.set_velocity(still);
            self.rate = wanted;
            return true;
        }
        let cut = targets.snap
            || (changed
                && match (targets.segment, previous) {
                    (Some(entered), _) => transitions[entered].cut_in,
                    (None, Some(left)) => transitions[left].cut_out,
                    (None, None) => false,
                });

        let framing_jump = XY::new(
            targets.center.x - center_sim.target_position.x,
            targets.center.y - center_sim.target_position.y,
        );
        center_sim.set_target_position(targets.center);
        aux_sim.set_target_position(XY::new(targets.amount, targets.activity));

        if cut {
            center_sim.set_position(targets.center);
            center_sim.set_velocity(still);
            aux_sim.set_position(XY::new(targets.amount, targets.activity));
            aux_sim.set_velocity(still);
            self.pan_sim.set_position(still);
            self.pan_sim.set_velocity(still);
            self.rate = wanted;
            return true;
        }

        if aux_sim.position.x <= CENTER_PREAIM_MAX_AMOUNT {
            center_sim.set_position(targets.center);
            center_sim.set_velocity(still);
            self.pan_sim.set_position(still);
            self.pan_sim.set_velocity(still);
        } else if changed && targets.segment.is_some() {
            center_sim.set_position(XY::new(
                center_sim.position.x + framing_jump.x,
                center_sim.position.y + framing_jump.y,
            ));
            self.pan_sim.set_position(XY::new(
                self.pan_sim.position.x - framing_jump.x,
                self.pan_sim.position.y - framing_jump.y,
            ));
        }
        center_sim.run(STEP_MS as f32);

        if self.rate != wanted {
            self.rate = self.rate_toward(wanted, aux_sim);
        }
        let scaled_step = (STEP_MS * f64::from(self.rate)) as f32;
        aux_sim.run(scaled_step);
        self.pan_sim.run(scaled_step);
        false
    }

    // A spring stepped in scaled time holds a scaled velocity, and the
    // on-screen velocity is that times the rate. Switching the rate in one
    // step is a hard brake or a kick on screen; rescaling the velocity instead
    // carries a slower zoom past its amount. Leaving the velocity alone and
    // easing the rate keeps the spring on the path it would take at any one
    // speed, so it cannot overshoot, and the screen never sees a step.
    fn rate_toward(&self, wanted: f32, aux_sim: &SpringMassDamperSimulation) -> f32 {
        let fastest = [
            aux_sim.velocity.x,
            aux_sim.velocity.y,
            self.pan_sim.velocity.x,
            self.pan_sim.velocity.y,
        ]
        .into_iter()
        .fold(0.0f32, |fastest, velocity| fastest.max(velocity.abs()));
        if fastest * (wanted - self.rate).abs() <= Self::UNSEEN_VELOCITY_CHANGE {
            wanted
        } else if wanted > self.rate {
            (self.rate * self.slew).min(wanted)
        } else {
            (self.rate / self.slew).max(wanted)
        }
    }
}

/// Segments with a NaN bound can never be active, so they are left out of the
/// binary-searched index.
#[derive(Default)]
struct ZoomSegmentIndex {
    ordered: Vec<usize>,
    starts: Vec<f64>,
    /// Running maximum of `end`, so the first entry reaching `t` is also the
    /// first segment whose own end reaches `t`.
    max_ends: Vec<f64>,
    instant_windows: Vec<(f64, f64)>,
}

impl ZoomSegmentIndex {
    fn new(zoom_segments: &[ZoomSegment]) -> Self {
        let mut index = Self::default();
        let mut max_end = f64::NEG_INFINITY;
        for (i, segment) in zoom_segments.iter().enumerate() {
            if segment.cuts_both_sides() {
                index.instant_windows.push((
                    segment.start - INSTANT_SNAP_WINDOW_SECS,
                    segment.end + INSTANT_SNAP_WINDOW_SECS,
                ));
            }
            if segment.start.is_nan() || segment.end.is_nan() {
                continue;
            }
            max_end = max_end.max(segment.end);
            index.ordered.push(i);
            index.starts.push(segment.start);
            index.max_ends.push(max_end);
        }
        index
    }

    /// Same active predicate `SegmentsCursor` used: (start, end].
    fn active_at(&self, timeline_secs: f64) -> Option<usize> {
        let started = self.starts.partition_point(|&start| timeline_secs > start);
        let first_reaching = self
            .max_ends
            .partition_point(|&max_end| max_end < timeline_secs);
        (first_reaching < started).then(|| self.ordered[first_reaching])
    }

    /// Active over [start, end): a segment counts from its first instant.
    fn active_from(&self, timeline_secs: f64) -> Option<usize> {
        let started = self.starts.partition_point(|&start| start <= timeline_secs);
        let first_reaching = self
            .max_ends
            .partition_point(|&max_end| max_end <= timeline_secs);
        (first_reaching < started).then(|| self.ordered[first_reaching])
    }

    fn snaps_at(&self, timeline_secs: f64) -> bool {
        self.instant_windows
            .iter()
            .any(|&(start, end)| timeline_secs >= start && timeline_secs <= end)
    }

    fn starting_within(&self, timeline_secs: f64, lead_secs: f64) -> Option<usize> {
        let next = self.starts.partition_point(|&start| start < timeline_secs);
        self.starts
            .get(next)
            .filter(|&&start| start - timeline_secs <= lead_secs)
            .map(|_| self.ordered[next])
    }
}

const WINDOW_SEED_TOLERANCE: f64 = 1e-7;

fn samples_for_time(timeline_secs: f32) -> usize {
    let need_ms = (f64::from(timeline_secs).max(0.0)) * 1000.0;
    ((need_ms / STEP_MS).ceil() as usize).saturating_add(2)
}

fn spring_decay_rate(spring: ScreenMovementSpring) -> f64 {
    let mass = f64::from(spring.mass.max(0.001));
    let stiffness = f64::from(spring.stiffness);
    if !stiffness.is_finite() || stiffness <= 0.0 {
        return 0.0;
    }
    let omega0 = (stiffness / mass).sqrt();
    let zeta = f64::from(spring.damping) / (2.0 * (stiffness * mass).sqrt());
    if !zeta.is_finite() || zeta <= 0.0 {
        return 0.0;
    }
    let rate = if zeta < 1.0 {
        zeta * omega0
    } else if zeta > 1.0 {
        omega0 * (zeta - (zeta * zeta - 1.0).sqrt())
    } else {
        omega0
    };
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        0.0
    }
}

/// How much prefix before a requested window a fresh seed needs for its
/// transient difference from the baseline to fall below
/// [`WINDOW_SEED_TOLERANCE`]. Springs that do not decay return infinity, which
/// makes the window simulate from t=0 instead.
fn window_warmup_secs(spring: ScreenMovementSpring, max_amount: f64) -> f64 {
    let rate = spring_decay_rate(spring);
    if rate <= 0.0 || !max_amount.is_finite() || max_amount > 1e6 {
        return f64::INFINITY;
    }
    let bound = 1e4 * (1.0 + max_amount);
    (bound / WINDOW_SEED_TOLERANCE).ln() / rate + 0.5
}

/// Timeline range a caller will sample. A windowed timeline only caches
/// samples through `to_secs`; `from_secs` bounds the prefix warmup so sampling
/// earlier than `from_secs` is outside its contract.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomTimelineWindow {
    pub from_secs: f32,
    pub to_secs: f32,
}

/// Project-level immutable inputs shared by every per-clip zoom timeline a
/// render session builds.
pub struct ZoomProjectPlan {
    zoom_segments: Arc<[ZoomSegment]>,
    segment_index: Arc<ZoomSegmentIndex>,
    transitions: Arc<Vec<SegmentTransition>>,
    longest_lead_secs: f64,
    time_map: Arc<[TimeMapSegment]>,
    time_map_ordered: bool,
    lead_in_secs: f64,
    crops: CursorCropMaps,
    follow: FollowRule,
    camera_clearance: Option<Arc<CameraClearance>>,
    spring: ScreenMovementSpring,
    paced: bool,
}

impl ZoomProjectPlan {
    /// Builds the shared immutable plan for one camera layout. Timelines that
    /// reference the same plan do not copy the segment index, transitions,
    /// edit map, crop maps, or camera clearance.
    pub fn for_project(
        project: &ProjectConfiguration,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
    ) -> Self {
        Self::from_parts(
            project
                .timeline
                .as_ref()
                .map(|timeline| timeline.zoom_segments.as_slice())
                .unwrap_or(&[]),
            project.timeline.as_ref(),
            project.screen_movement_spring,
            CursorCropMaps::from_project(project, screen_size),
            FollowRule::for_version(project.screen_motion_version),
            CameraClearance::from_project(project, screen_size, camera_size).map(Arc::new),
        )
    }

    fn from_parts(
        zoom_segments: &[ZoomSegment],
        timeline: Option<&TimelineConfiguration>,
        spring: ScreenMovementSpring,
        crops: CursorCropMaps,
        follow: FollowRule,
        camera_clearance: Option<Arc<CameraClearance>>,
    ) -> Self {
        let mut zoom_segments = zoom_segments.to_vec();
        // A clip overlap can collapse a zoom to a point. Even without an active
        // frame it could attract an early start or slow the previous zoom out.
        zoom_segments.retain(|segment| can_play(segment) || !requests_pacing(segment));
        zoom_segments.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
        let segment_index = ZoomSegmentIndex::new(&zoom_segments);
        let time_map = if zoom_segments.is_empty() {
            Vec::new()
        } else {
            build_time_map(timeline)
        };
        let time_map_ordered = ordered_time_map(&time_map);
        let base_lead_in = if spring.start_zooms_early {
            ScreenMovementSpring::EARLY_START_SECS
        } else {
            0.0
        };
        let (transitions, paced) = segment_transitions(&zoom_segments, spring, base_lead_in);
        let longest_lead_secs = transitions.iter().fold(0.0f64, |longest, transition| {
            longest.max(transition.lead_secs)
        });
        let lead_in_secs = base_lead_in.max(longest_lead_secs);
        Self {
            zoom_segments: zoom_segments.into(),
            segment_index: Arc::new(segment_index),
            transitions: Arc::new(transitions),
            longest_lead_secs,
            time_map: time_map.into(),
            time_map_ordered,
            lead_in_secs,
            crops,
            follow,
            camera_clearance,
            spring,
            paced,
        }
    }
}

/// Deterministic, lazily precomputed zoom transform timeline.
///
/// Construction is cheap (clusters only); integration happens on demand via
/// [`Self::ensure_precomputed_until`] which must be called from a mutable
/// phase (exactly where the old focus interpolator's precompute ran) before
/// [`Self::sample`] is used for the corresponding frame times.
pub struct ZoomTransformTimeline {
    samples: Vec<TimelineSample>,
    state: Option<PrecomputeState>,
    zoom_segments: Arc<[ZoomSegment]>,
    segment_index: Arc<ZoomSegmentIndex>,
    /// Parallel to `zoom_segments` (see [`segment_transitions`]).
    transitions: Arc<Vec<SegmentTransition>>,
    /// The longest `lead_secs` of any segment, 0 when none is moved to ahead
    /// of its start.
    longest_lead_secs: f64,
    /// Parallel to `zoom_segments`: prebuilt clusters (RECORDING-time ms) for
    /// Auto segments, `None` for Manual ones.
    clusters: Vec<Option<ZoomClusters>>,
    time_map: Arc<[TimeMapSegment]>,
    time_map_ordered: bool,
    recording_clip: Option<u32>,
    prefer_outgoing: bool,
    lead_in_secs: f64,
    follow: FollowRule,
    camera_clearance: Option<Arc<CameraClearance>>,
    /// Total number of samples covering [0, duration] plus one lerp partner.
    total_samples: usize,
    sample_offset: usize,
    computed_limit: usize,
}

struct RecordingClipSelection {
    recording_clip: Option<u32>,
    prefer_outgoing: bool,
}

impl ZoomTransformTimeline {
    pub fn new(
        zoom_segments: &[ZoomSegment],
        timeline: Option<&TimelineConfiguration>,
        cursor_events: &CursorEvents,
        spring: ScreenMovementSpring,
        duration_secs: f64,
        crop: Option<CursorCropMap>,
    ) -> Self {
        Self::new_for_recording_clip(
            zoom_segments,
            timeline,
            cursor_events,
            spring,
            duration_secs,
            CursorCropMaps {
                base: crop,
                styles: Vec::new(),
            },
            RecordingClipSelection {
                recording_clip: None,
                prefer_outgoing: false,
            },
            FollowRule::BoxMiddle,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_for_recording_clip(
        zoom_segments: &[ZoomSegment],
        timeline: Option<&TimelineConfiguration>,
        cursor_events: &CursorEvents,
        spring: ScreenMovementSpring,
        duration_secs: f64,
        crops: CursorCropMaps,
        selection: RecordingClipSelection,
        follow: FollowRule,
        camera_clearance: Option<CameraClearance>,
    ) -> Self {
        let plan = ZoomProjectPlan::from_parts(
            zoom_segments,
            timeline,
            spring,
            crops,
            follow,
            camera_clearance.map(Arc::new),
        );
        Self::new_for_recording_clip_with_plan(&plan, cursor_events, duration_secs, selection, None)
    }

    fn new_for_recording_clip_with_plan(
        plan: &ZoomProjectPlan,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        selection: RecordingClipSelection,
        window: Option<ZoomTimelineWindow>,
    ) -> Self {
        let RecordingClipSelection {
            recording_clip,
            prefer_outgoing,
        } = selection;
        let zoom_segments = Arc::clone(&plan.zoom_segments);
        let segment_index = Arc::clone(&plan.segment_index);
        let transitions = Arc::clone(&plan.transitions);
        let longest_lead_secs = plan.longest_lead_secs;
        let time_map = Arc::clone(&plan.time_map);
        let time_map_ordered = plan.time_map_ordered;
        let lead_in_secs = plan.lead_in_secs;
        let follow = plan.follow;
        let camera_clearance = plan.camera_clearance.clone();

        let duration_secs = if duration_secs.is_finite() {
            duration_secs.max(0.0)
        } else {
            0.0
        };
        // One sample per step across the duration, plus one trailing sample so
        // a lookup right at the end always has a lerp partner.
        let total_samples = ((duration_secs * 1000.0 / STEP_MS).ceil() as usize).saturating_add(2);
        if zoom_segments.is_empty() {
            return Self {
                samples: Vec::new(),
                state: None,
                zoom_segments,
                segment_index,
                transitions,
                longest_lead_secs,
                clusters: Vec::new(),
                time_map,
                time_map_ordered,
                recording_clip,
                prefer_outgoing,
                lead_in_secs,
                follow,
                camera_clearance,
                total_samples: 1,
                sample_offset: 0,
                computed_limit: 1,
            };
        }

        let window = window.map(|window| {
            let from_secs = if window.from_secs.is_finite() {
                window.from_secs.max(0.0)
            } else {
                0.0
            };
            let to_secs = if window.to_secs.is_finite() {
                window.to_secs.max(0.0)
            } else {
                duration_secs as f32
            };
            ZoomTimelineWindow {
                from_secs,
                to_secs: to_secs.max(from_secs),
            }
        });
        let window_limit = window.map_or(total_samples, |window| {
            samples_for_time(window.to_secs).min(total_samples)
        });
        let windowed_prefix = window.is_some() && !plan.paced;
        // Paced segments change the integration rate based on state, so their
        // prefix is never rewound: only state-blind decay makes the warmup
        // seed equivalent within tolerance.
        let start_step = if windowed_prefix && let Some(window) = window {
            let first = f64::from(window.from_secs);
            let max_amount = zoom_segments
                .iter()
                .filter(|segment| segment.amount.is_finite())
                .fold(1.0f64, |max, segment| max.max(segment.amount.max(1.0)));
            let warmup = window_warmup_secs(plan.spring, max_amount);
            if warmup.is_finite() && first > warmup {
                let step = ((first - warmup) * 1000.0 / STEP_MS).floor() as usize;
                step.min(window_limit.saturating_sub(2)).max(1)
            } else {
                0
            }
        } else {
            0
        };
        let computed_limit = window_limit
            .max((start_step + 2).min(total_samples))
            .min(total_samples);

        let mut timeline = Self {
            samples: Vec::new(),
            state: None,
            zoom_segments,
            segment_index,
            transitions,
            longest_lead_secs,
            clusters: Vec::new(),
            time_map,
            time_map_ordered,
            recording_clip,
            prefer_outgoing,
            lead_in_secs,
            follow,
            camera_clearance,
            total_samples,
            sample_offset: start_step,
            computed_limit,
        };

        let cluster_range = windowed_prefix.then(|| {
            let start_secs = start_step as f64 * STEP_MS / 1000.0;
            let end_secs = (computed_limit.saturating_sub(1)) as f64 * STEP_MS / 1000.0;
            let margin =
                timeline.longest_lead_secs.max(INSTANT_SNAP_WINDOW_SECS) + STEP_MS / 1000.0 * 2.0;
            (start_secs - margin, end_secs + margin)
        });
        timeline.fill_clusters(cursor_events, &plan.crops, plan.follow, cluster_range);
        timeline.wait_for_the_pointer(cursor_events, &plan.crops, plan.spring);

        let spring_config = SpringMassDamperSimulationConfig {
            tension: plan.spring.stiffness,
            mass: plan.spring.mass,
            friction: plan.spring.damping,
        };
        let start_secs = start_step as f64 * STEP_MS / 1000.0;
        let initial = if start_step == 0 {
            // Seeded without the lead-in: a zoom starting within it still has to
            // animate in from the unzoomed opening frame.
            timeline.targets_with_lead(0.0, XY::new(0.5, 0.5), 0.0)
        } else {
            timeline.targets_with_lead(start_secs, XY::new(0.5, 0.5), timeline.lead_in_secs)
        };
        let mut center_sim = SpringMassDamperSimulation::new(spring_config);
        center_sim.set_position(initial.center);
        center_sim.set_velocity(XY::new(0.0, 0.0));
        center_sim.set_target_position(initial.center);

        let mut aux_sim = SpringMassDamperSimulation::new(spring_config);
        aux_sim.set_position(XY::new(initial.amount, initial.activity));
        aux_sim.set_velocity(XY::new(0.0, 0.0));
        aux_sim.set_target_position(XY::new(initial.amount, initial.activity));

        timeline.samples.push(TimelineSample {
            amount: initial.amount.max(1.0),
            center: XY::new(
                initial.center.x.clamp(0.0, 1.0),
                initial.center.y.clamp(0.0, 1.0),
            ),
            activity: initial.activity.clamp(0.0, 1.0),
            snapped: false,
        });
        let pace = plan.paced.then(|| {
            Pace::new(
                spring_config,
                initial.segment,
                &timeline.transitions,
                timeline.follow,
            )
        });
        timeline.state = Some(PrecomputeState {
            center_sim,
            aux_sim,
            held_center_target: initial.center,
            pace,
        });
        timeline
    }

    fn fill_clusters(
        &mut self,
        cursor_events: &CursorEvents,
        crops: &CursorCropMaps,
        follow: FollowRule,
        range: Option<(f64, f64)>,
    ) {
        let moves_time_ordered = self
            .zoom_segments
            .iter()
            .any(|segment| matches!(segment.mode, ZoomMode::Auto))
            && cursor_events
                .moves
                .is_sorted_by(|a, b| a.time_ms <= b.time_ms);
        let mut clusters = Vec::with_capacity(self.zoom_segments.len());
        for segment in self.zoom_segments.iter() {
            let relevant =
                range.is_none_or(|(start, end)| segment.end >= start && segment.start <= end);
            if !relevant || matches!(segment.mode, ZoomMode::Manual { .. }) {
                clusters.push(None);
                continue;
            }
            let recording_start = map_timeline_to_recording_secs(
                &self.time_map,
                segment.start,
                self.recording_clip,
                self.prefer_outgoing,
            );
            let recording_end = map_timeline_to_recording_secs(
                &self.time_map,
                segment.end,
                self.recording_clip,
                self.prefer_outgoing,
            )
            .max(recording_start);
            let cut = cursor_events_across_cut(
                &self.time_map,
                segment,
                self.recording_clip,
                cursor_events,
            );
            let (events, recording_start, recording_end) = match &cut {
                Some((events, start, end)) => (events, *start, *end),
                None => (cursor_events, recording_start, recording_end),
            };
            clusters.push(Some(ZoomClusters::new(
                events,
                moves_time_ordered || cut.is_some(),
                recording_start,
                recording_end,
                segment,
                crops,
                follow,
            )));
        }
        self.clusters = clusters;
    }

    /// Whether a project edit can keep zoom samples for unchanged recording
    /// data, screen dimensions, clip selection, and explicit duration.
    pub fn project_inputs_match(
        before: &ProjectConfiguration,
        after: &ProjectConfiguration,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
    ) -> bool {
        let before_timeline = before.timeline.as_ref();
        let after_timeline = after.timeline.as_ref();
        let before_zooms = before_timeline
            .map(|timeline| timeline.zoom_segments.as_slice())
            .unwrap_or_default();
        let after_zooms = after_timeline
            .map(|timeline| timeline.zoom_segments.as_slice())
            .unwrap_or_default();
        let had_outgoing = before_timeline.is_some_and(|timeline| !timeline.transitions.is_empty());
        let needs_outgoing =
            after_timeline.is_some_and(|timeline| !timeline.transitions.is_empty());
        if before_zooms != after_zooms || had_outgoing != needs_outgoing {
            return false;
        }
        if before_zooms.is_empty() {
            return true;
        }

        before.screen_movement_spring == after.screen_movement_spring
            && FollowRule::for_version(before.screen_motion_version)
                == FollowRule::for_version(after.screen_motion_version)
            && before_timeline.map(TimelineConfiguration::duration)
                == after_timeline.map(TimelineConfiguration::duration)
            && build_time_map(before_timeline) == build_time_map(after_timeline)
            && CursorCropMaps::from_project(before, screen_size)
                == CursorCropMaps::from_project(after, screen_size)
            && CameraClearance::from_project(before, screen_size, camera_size)
                == CameraClearance::from_project(after, screen_size, camera_size)
    }

    /// Convenience constructor pulling zoom segments, edit mapping, spring
    /// config and crop mapping out of a [`ProjectConfiguration`].
    /// `screen_size` is the raw recorded display size in px
    /// (`RenderOptions::screen_size`), needed to normalize the project's
    /// pixel-space crop into cursor UV space.
    pub fn from_project(
        project: &ProjectConfiguration,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        screen_size: XY<u32>,
    ) -> Self {
        Self::from_project_for_recording_clip(
            project,
            cursor_events,
            duration_secs,
            screen_size,
            None,
            None,
            false,
        )
    }

    /// `camera_size` is the recorded camera's size in px
    /// (`RenderOptions::camera_size`); auto zooms keep their focus clear of
    /// the camera bubble when it is set.
    pub fn from_project_for_clip(
        project: &ProjectConfiguration,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
        recording_clip: u32,
    ) -> Self {
        Self::from_project_for_recording_clip(
            project,
            cursor_events,
            duration_secs,
            screen_size,
            camera_size,
            Some(recording_clip),
            false,
        )
    }

    pub fn from_project_for_outgoing_clip(
        project: &ProjectConfiguration,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
        recording_clip: u32,
    ) -> Self {
        Self::from_project_for_recording_clip(
            project,
            cursor_events,
            duration_secs,
            screen_size,
            camera_size,
            Some(recording_clip),
            true,
        )
    }

    /// Windowed constructor for exporters and one-off preview frames. Unpaced
    /// projects simulate only a bounded warmup prefix plus the window (within
    /// `WINDOW_SEED_TOLERANCE` of full precompute); paced projects fall back to
    /// an exact prefix from t=0.
    pub fn from_project_for_clip_in_window(
        project: &ProjectConfiguration,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
        recording_clip: u32,
        window: ZoomTimelineWindow,
    ) -> Self {
        let plan = ZoomProjectPlan::for_project(project, screen_size, camera_size);
        Self::from_project_for_clip_with_plan_in_window(
            &plan,
            cursor_events,
            duration_secs,
            recording_clip,
            window,
        )
    }

    /// Outgoing-transition counterpart of
    /// [`Self::from_project_for_clip_in_window`].
    pub fn from_project_for_outgoing_clip_in_window(
        project: &ProjectConfiguration,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
        recording_clip: u32,
        window: ZoomTimelineWindow,
    ) -> Self {
        let plan = ZoomProjectPlan::for_project(project, screen_size, camera_size);
        Self::from_project_for_outgoing_clip_with_plan_in_window(
            &plan,
            cursor_events,
            duration_secs,
            recording_clip,
            window,
        )
    }

    /// Windowed incoming timeline sharing a prebuilt [`ZoomProjectPlan`].
    pub fn from_project_for_clip_with_plan_in_window(
        plan: &ZoomProjectPlan,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        recording_clip: u32,
        window: ZoomTimelineWindow,
    ) -> Self {
        Self::new_for_recording_clip_with_plan(
            plan,
            cursor_events,
            duration_secs,
            RecordingClipSelection {
                recording_clip: Some(recording_clip),
                prefer_outgoing: false,
            },
            Some(window),
        )
    }

    /// Windowed outgoing timeline sharing a prebuilt [`ZoomProjectPlan`].
    pub fn from_project_for_outgoing_clip_with_plan_in_window(
        plan: &ZoomProjectPlan,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        recording_clip: u32,
        window: ZoomTimelineWindow,
    ) -> Self {
        Self::new_for_recording_clip_with_plan(
            plan,
            cursor_events,
            duration_secs,
            RecordingClipSelection {
                recording_clip: Some(recording_clip),
                prefer_outgoing: true,
            },
            Some(window),
        )
    }

    #[cfg(test)]
    fn precomputed_sample_count(&self) -> usize {
        self.samples.len()
    }

    #[cfg(test)]
    fn built_cluster_count(&self) -> usize {
        self.clusters
            .iter()
            .filter(|cluster| cluster.is_some())
            .count()
    }

    fn from_project_for_recording_clip(
        project: &ProjectConfiguration,
        cursor_events: &CursorEvents,
        duration_secs: f64,
        screen_size: XY<u32>,
        camera_size: Option<XY<u32>>,
        recording_clip: Option<u32>,
        prefer_outgoing: bool,
    ) -> Self {
        let plan = ZoomProjectPlan::for_project(project, screen_size, camera_size);
        Self::new_for_recording_clip_with_plan(
            &plan,
            cursor_events,
            duration_secs,
            RecordingClipSelection {
                recording_clip,
                prefer_outgoing,
            },
            None,
        )
    }

    /// Extends the precomputed cache to cover `timeline_secs`. Amortized and
    /// cheap (125 trivial steps per second of content); a no-op once the
    /// requested range — or the whole duration — is covered.
    pub fn ensure_precomputed_until(&mut self, timeline_secs: f32) {
        if self.state.is_none() {
            return;
        }
        let need_samples = samples_for_time(timeline_secs)
            .min(self.total_samples)
            .min(self.computed_limit);
        let dense_need = need_samples.saturating_sub(self.sample_offset);
        while self.samples.len() < dense_need && self.state.is_some() {
            self.advance_one_step();
        }
    }

    /// Precomputes the full duration.
    pub fn precompute(&mut self) {
        while self.state.is_some() {
            self.advance_one_step();
        }
    }

    /// Samples the transform at a TIMELINE timestamp: binary index + lerp over
    /// the precomputed steps. No allocation, no locks, no simulation work —
    /// safe for the render hot path. Times outside the precomputed range clamp
    /// to the nearest cached sample.
    pub fn sample(&self, timeline_secs: f32) -> InterpolatedZoom {
        let Some(last_dense) = self.samples.len().checked_sub(1) else {
            return InterpolatedZoom {
                t: 0.0,
                bounds: SegmentBounds::default(),
            };
        };
        let last = self.sample_offset + last_dense;
        let pos = (f64::from(timeline_secs).max(0.0)) * 1000.0 / STEP_MS;
        let idx = (pos as usize).clamp(self.sample_offset, last);
        let next = (idx + 1).min(last);
        let frac = (pos - idx as f64).clamp(0.0, 1.0) as f32;

        let a = self.samples[idx - self.sample_offset];
        let b = self.samples[next - self.sample_offset];

        let amount = a.amount + (b.amount - a.amount) * frac;
        let center_x = a.center.x + (b.center.x - a.center.x) * frac;
        let center_y = a.center.y + (b.center.y - a.center.y) * frac;
        let activity = a.activity + (b.activity - a.activity) * frac;

        InterpolatedZoom {
            t: f64::from(activity).clamp(0.0, 1.0),
            bounds: SegmentBounds::from_amount_center(
                f64::from(amount),
                XY::new(f64::from(center_x), f64::from(center_y)),
            ),
        }
    }

    /// Whether any precomputed step in `[from_secs, to_secs]` was an instant
    /// snap (no spring). Motion-effect consumers can use this to suppress
    /// velocity-derived effects across intentional discontinuities.
    pub fn snapped_within(&self, from_secs: f32, to_secs: f32) -> bool {
        if self.samples.is_empty() {
            return false;
        }
        let last = self.sample_offset + self.samples.len() - 1;
        let lo_ms = f64::from(from_secs.min(to_secs)).max(0.0) * 1000.0;
        let hi_ms = f64::from(from_secs.max(to_secs)).max(0.0) * 1000.0;
        let lo = ((lo_ms / STEP_MS) as usize).clamp(self.sample_offset, last) - self.sample_offset;
        let hi = ((hi_ms / STEP_MS).ceil() as usize).clamp(self.sample_offset, last)
            - self.sample_offset;
        self.samples[lo..=hi].iter().any(|s| s.snapped)
    }

    fn advance_one_step(&mut self) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        let held_center = state.held_center_target;

        let step_index = self.sample_offset + self.samples.len();
        let step_secs = step_index as f64 * STEP_MS / 1000.0;
        let targets = self.targets_at(step_secs, held_center);

        let Some(state) = self.state.as_mut() else {
            return;
        };

        if targets.segment.is_some() {
            state.held_center_target = targets.center;
        }

        let snapped = if let Some(pace) = state.pace.as_mut() {
            pace.advance(
                &mut state.center_sim,
                &mut state.aux_sim,
                &targets,
                &self.transitions,
                step_secs,
            )
        } else {
            Self::advance_unpaced(state, &targets);
            targets.snap
        };

        // Geometric safety: a sprung amount below 1 would show out-of-bounds
        // background ("bounce-out"), so clamp and kill velocity on that axis
        // only. Centers are clamped per-sample instead (the spring target is
        // always in-band, so overshoot is transient and tiny).
        if state.aux_sim.position.x < 1.0 {
            state.aux_sim.position.x = 1.0;
            state.aux_sim.velocity.x = 0.0;
        }

        let center = match &state.pace {
            Some(pace) => XY::new(
                state.center_sim.position.x + pace.pan_sim.position.x,
                state.center_sim.position.y + pace.pan_sim.position.y,
            ),
            None => state.center_sim.position,
        };
        self.samples.push(TimelineSample {
            amount: state.aux_sim.position.x,
            center: XY::new(center.x.clamp(0.0, 1.0), center.y.clamp(0.0, 1.0)),
            activity: state.aux_sim.position.y.clamp(0.0, 1.0),
            snapped,
        });

        if self.sample_offset + self.samples.len() >= self.computed_limit {
            self.state = None;
        }
    }

    fn advance_unpaced(state: &mut PrecomputeState, targets: &StepTargets) {
        state.center_sim.set_target_position(targets.center);
        state
            .aux_sim
            .set_target_position(XY::new(targets.amount, targets.activity));

        if targets.snap {
            // Instant animation: park the springs on the target with zero
            // velocity so no motion (or motion-derived effect) leaks through.
            state.center_sim.set_position(targets.center);
            state.center_sim.set_velocity(XY::new(0.0, 0.0));
            state
                .aux_sim
                .set_position(XY::new(targets.amount, targets.activity));
            state.aux_sim.set_velocity(XY::new(0.0, 0.0));
        } else {
            // While the amount spring sits at identity the viewport shows the
            // whole frame no matter where the center is — the center channel
            // is unobservable, so track its target instantly (free pre-aim).
            // An incoming zoom then launches already aimed at its focus and
            // scales straight toward it, instead of zooming about the stale
            // center and dragging over at high magnification (a huge late pan
            // that also detonated the motion blur). The epsilon bounds any
            // theoretical pop to sub-pixel: (amount - 1) * |center jump| of
            // the card, i.e. < 0.05% of the card size.
            if state.aux_sim.position.x <= CENTER_PREAIM_MAX_AMOUNT {
                state.center_sim.set_position(targets.center);
                state.center_sim.set_velocity(XY::new(0.0, 0.0));
            }
            state.center_sim.run(STEP_MS as f32);
            state.aux_sim.run(STEP_MS as f32);
        }
    }

    /// Between two zooms too close for a rest the camera makes one move from
    /// the first to the second. Starting it as the first ends would leave a
    /// pointer still working there out of the picture, so the first zoom's
    /// framing is kept until the pointer leaves it, and at the latest until
    /// the second zoom starts. Without the pointer's path through the gap,
    /// because the recording has none or a split or a transition between
    /// clips falls inside it, the move starts as the first zoom ends.
    fn wait_for_the_pointer(
        &mut self,
        cursor_events: &CursorEvents,
        crops: &CursorCropMaps,
        spring: ScreenMovementSpring,
    ) {
        let moves = &cursor_events.moves;
        if moves.is_empty()
            || !self.transitions.iter().any(|next| next.hold_secs > 0.0)
            || !moves.is_sorted_by(|a, b| a.time_ms <= b.time_ms)
        {
            return;
        }
        let step_secs = STEP_MS / 1000.0;
        for index in 1..self.transitions.len() {
            let across = self.transitions[index].hold_secs;
            let (ends, starts) = (
                self.zoom_segments[index - 1].end,
                self.zoom_segments[index].start,
            );
            // One stretch of one recording has to run through the whole gap:
            // across a split or inside a transition between clips the
            // pointer's path is not the picture's.
            let mut spans = self
                .time_map
                .iter()
                .filter(|clip| clip.timeline_start < starts && clip.timeline_end > ends);
            let one_clip = self.time_map.is_empty()
                || matches!(
                    (spans.next(), spans.next()),
                    (Some(clip), None) if clip.timeline_start <= ends && starts <= clip.timeline_end
                );
            if across <= 0.0 || !one_clip {
                continue;
            }
            // Asked for with nothing led into, the targets part-way through
            // the gap are the framing the camera keeps.
            let join_lead = std::mem::replace(
                &mut Arc::make_mut(&mut self.transitions)[index].lead_secs,
                -1.0,
            );
            let kept = self.targets_at(ends + across / 2.0, XY::new(0.5, 0.5));
            if kept.segment != Some(index - 1) {
                Arc::make_mut(&mut self.transitions)[index].lead_secs = join_lead;
                continue;
            }
            let picture = KeptPicture::new(&kept);
            let leaves = (0..(across / step_secs).ceil() as usize)
                .map(|step| ends + step as f64 * step_secs)
                .find(|secs| {
                    self.pointer_at(moves, crops, *secs)
                        .is_some_and(|pointer| !picture.keeps(pointer))
                });
            let lead = leaves.map_or(0.0, |secs| (starts - secs).clamp(0.0, across));
            let next = &self.zoom_segments[index];
            let chosen = next.transition_speed(ZoomSide::In);
            if chosen < 1.0 {
                // The move in has from where it starts to the end of the
                // segment to land in.
                let to_land = spring_landing_secs(spring) / (next.end - next.start + lead);
                Arc::make_mut(&mut self.transitions)[index].into =
                    chosen.max(to_land.min(1.0)) as f32;
            }
            Arc::make_mut(&mut self.transitions)[index].lead_secs = lead;
        }
    }

    /// Where the recorded pointer is at a time on the timeline, in the
    /// picture's own coordinates.
    fn pointer_at(
        &self,
        moves: &[cap_project::CursorMoveEvent],
        crops: &CursorCropMaps,
        timeline_secs: f64,
    ) -> Option<(f64, f64)> {
        let recording_ms = map_timeline_to_recording_secs(
            time_map_at(&self.time_map, timeline_secs, self.time_map_ordered),
            timeline_secs,
            self.recording_clip,
            self.prefer_outgoing,
        ) * 1000.0;
        let after = moves.partition_point(|event| event.time_ms <= recording_ms);
        let event = moves.get(after.saturating_sub(1))?;
        if event.is_visibility_break() {
            return None;
        }
        let crop = crops
            .styles
            .iter()
            .rev()
            .find(|style| timeline_secs >= style.start && timeline_secs < style.end)
            .map_or(crops.base, |style| style.crop);
        Some(crop.map_or((event.x, event.y), |crop| crop.map(event.x, event.y)))
    }

    /// A segment aimed at while none is active, and the moment it is framed
    /// as. A zoom led into ahead of its start is aimed at as it opens: an
    /// early zoom, whose lead stretches with a slower spring so that it still
    /// lands as the segment opens, or a zoom taking over from one too close
    /// before it. Until such a take-over begins, the zoom before stays on
    /// screen as it closed. Kept out of line: the step runs this only between
    /// zooms, and only when something leads into a zoom.
    #[inline(never)]
    fn led_into(&self, timeline_secs: f64) -> Option<(usize, f64)> {
        let next = self
            .segment_index
            .starting_within(timeline_secs, self.longest_lead_secs)?;
        let until_start = self.zoom_segments[next].start - timeline_secs;
        if until_start <= self.transitions[next].lead_secs {
            Some((next, timeline_secs.max(self.zoom_segments[next].start)))
        } else if until_start <= self.transitions[next].hold_secs {
            let before = next.checked_sub(1)?;
            Some((before, self.zoom_segments[before].end))
        } else {
            None
        }
    }

    fn targets_at(&self, timeline_secs: f64, held_center: XY<f32>) -> StepTargets {
        self.targets_with_lead(timeline_secs, held_center, self.lead_in_secs)
    }

    fn targets_with_lead(
        &self,
        timeline_secs: f64,
        held_center: XY<f32>,
        lead_in_secs: f64,
    ) -> StepTargets {
        let snap = self.segment_index.snaps_at(timeline_secs);
        let active = match self.follow {
            FollowRule::BoxMiddle => self.segment_index.active_at(timeline_secs),
            FollowRule::TimeWeighted => self.segment_index.active_from(timeline_secs),
        };
        // An active segment is framed as it is now.
        let active = active.map(|index| (index, timeline_secs)).or_else(|| {
            (lead_in_secs > 0.0 && !snap)
                .then(|| self.led_into(timeline_secs))
                .flatten()
        });

        match active {
            Some((index, timeline_secs)) => {
                let segment = &self.zoom_segments[index];
                let amount = if segment.amount.is_finite() {
                    segment.amount.max(1.0)
                } else {
                    1.0
                };
                let center = match segment.mode {
                    ZoomMode::Manual { x, y } => {
                        (f64::from(x).clamp(0.0, 1.0), f64::from(y).clamp(0.0, 1.0))
                    }
                    ZoomMode::Auto => {
                        let recording_ms = map_timeline_to_recording_secs(
                            time_map_at(&self.time_map, timeline_secs, self.time_map_ordered),
                            timeline_secs,
                            self.recording_clip,
                            self.prefer_outgoing,
                        ) * 1000.0;
                        let focus = self.clusters[index]
                            .as_ref()
                            .and_then(|clusters| clusters.center_at(timeline_secs, recording_ms))
                            .unwrap_or(FALLBACK_FOCUS);
                        let focus = (focus.0.clamp(0.0, 1.0), focus.1.clamp(0.0, 1.0));
                        let center =
                            SegmentBounds::calculate_follow_center(focus, segment.edge_snap_ratio);
                        match &self.camera_clearance {
                            Some(clearance) if amount > 1.0 => {
                                clearance.clear_center(timeline_secs, focus, center, amount)
                            }
                            _ => center,
                        }
                    }
                };

                StepTargets {
                    amount: amount as f32,
                    center: XY::new(center.0 as f32, center.1 as f32),
                    activity: 1.0,
                    segment: Some(index),
                    snap,
                }
            }
            None => StepTargets {
                amount: 1.0,
                // Hold the last active framing while zooming out so the
                // outgoing shot stays anchored (irrelevant once amount = 1).
                center: held_center,
                activity: 0.0,
                segment: None,
                snap,
            },
        }
    }
}

/// Works out each segment's moves in and out.
///
/// A slowed move in that has no room to land by the end of its segment
/// speeds back up just enough to land inside it, never past normal. An early
/// start counts as room, as far back as the zoom before it leaves free, and
/// so does the gap a zoom takes over across. A segment that cuts on both
/// sides plays as released versions play it and has no speeds of its own.
///
/// Between two zooms that both ease, the gap has one of two shapes and
/// nothing in between. With room for the zoom-out to settle at the full
/// frame and rest there, it does, and the next zoom starts from the full
/// frame. With less, the picture would go part of the way out and turn
/// round, so the next zoom is led into from the moment this one ends and the
/// camera makes one move from one framing to the other; a zoom that touches
/// the one before it or starts while an earlier zoom is still on screen has
/// no gap before it and keeps what it did before. Where the recording
/// has the pointer, that move waits until the pointer leaves the first
/// zoom's picture. A zoom-out slower
/// than normal is not given more than a normal one to do it in: in a gap a
/// normal zoom-out could land and rest in, it speeds up just enough to do the
/// same, never past normal, so the camera never leaves for the next zoom
/// earlier than it would after a normal zoom-out. A zoom of no length
/// never plays, so nothing is handed to it or from it. Only a project that
/// already has a speed or a one-sided cut somewhere gets this: one without
/// keeps the motion it has always had. Whether the project has one is
/// returned with the moves: it is read off the speeds the zooms ask for, so
/// a short slow zoom sped up to land and a zoom-out refitted to normal speed
/// still count.
///
/// A zoom-out faster than the zoom after it eases down to that zoom's speed
/// just before it starts: a zoom that began while the gap still ran faster
/// would lurch in at that speed before settling to its own.
fn segment_transitions(
    zoom_segments: &[ZoomSegment],
    spring: ScreenMovementSpring,
    lead_in_secs: f64,
) -> (Vec<SegmentTransition>, bool) {
    let mut normal_landing_secs = None;
    let mut landing_secs =
        || *normal_landing_secs.get_or_insert_with(|| spring_landing_secs(spring));

    let mut free_from = 0.0f64;
    let mut transitions: Vec<SegmentTransition> = zoom_segments
        .iter()
        .map(|segment| {
            let cut_in = segment.cuts(ZoomSide::In);
            let cut_out = segment.cuts(ZoomSide::Out);
            let length = segment.end - segment.start;
            let room_before = if lead_in_secs > 0.0 {
                (segment.start - free_from).max(0.0)
            } else {
                0.0
            };
            // A zoom that cuts on both sides holds off early starts until its
            // snap window has passed.
            free_from = free_from.max(if segment.cuts_both_sides() {
                segment.end + INSTANT_SNAP_WINDOW_SECS
            } else {
                segment.end
            });
            let into = match segment.transition_speed(ZoomSide::In) {
                _ if cut_in => 1.0,
                speed if speed < 1.0 && length.is_finite() && length > 0.0 => {
                    let landing = landing_secs();
                    let with_full_lead = (landing - lead_in_secs).max(0.0) / length;
                    let with_room_before = landing / (length + room_before);
                    speed.max(with_full_lead.max(with_room_before).min(1.0))
                }
                speed => speed,
            };
            let after = if cut_out {
                1.0
            } else {
                segment.transition_speed(ZoomSide::Out)
            };
            let released_cut = segment.cuts_both_sides();
            let (into, after) = (into as f32, after as f32);
            SegmentTransition {
                into,
                after,
                yield_secs: f64::INFINITY,
                yield_rate: into,
                cut_in: cut_in && !released_cut,
                cut_out: cut_out && !released_cut,
                lead_secs: if lead_in_secs > 0.0 && !cut_in {
                    lead_in_secs / f64::from(into)
                } else {
                    -1.0
                },
                hold_secs: -1.0,
                start: segment.start,
            }
        })
        .collect();

    let paced = zoom_segments
        .iter()
        .any(|segment| can_play(segment) && requests_pacing(segment));
    let mut settled_secs = None;
    let omega = f64::from((spring.stiffness / spring.mass.max(0.001)).sqrt());
    // The latest end of any zoom so far; a bound that is not a number is
    // passed over.
    let mut reach = f64::NEG_INFINITY;
    for index in 1..transitions.len() {
        let (before, after) = (&zoom_segments[index - 1], &zoom_segments[index]);
        reach = reach.max(before.end);
        if before.cuts(ZoomSide::Out) || after.cuts(ZoomSide::In) {
            continue;
        }
        if after.start - reach <= 0.0 {
            // A zoom that touches the zoom before it, or starts while an
            // earlier zoom is still on screen, has no gap before it. The pair
            // keeps the hand-over it had before gaps were given their shapes:
            // a zoom-out a slower zoom catches runs at that zoom's speed,
            // blending back to its own as the room grows.
            let (out, next) = (transitions[index - 1].after, transitions[index]);
            if next.into < out {
                let slower = f64::from(next.into);
                let moves_from = after.start - next.lead_secs.max(0.0);
                let settle = landing_secs() / f64::from(out);
                let own_share = ((moves_from - before.end) / settle - 1.0).clamp(0.0, 1.0);
                if !own_share.is_nan() {
                    let blended = (slower * (f64::from(out) / slower).powf(own_share)) as f32;
                    transitions[index - 1].after = blended;
                    let easing_secs = (f64::from(blended) / slower).ln() / omega;
                    if easing_secs.is_finite() && easing_secs > 0.0 {
                        transitions[index - 1].yield_secs =
                            moves_from - easing_secs - STEP_MS / 1000.0;
                        transitions[index - 1].yield_rate = next.into;
                    }
                }
            }
            continue;
        }
        let mut out_rate = f64::from(transitions[index - 1].after);
        let moves_from = after.start - transitions[index].lead_secs.max(0.0);
        let free_secs = moves_from - before.end;
        if paced && can_play(before) && can_play(after) {
            let settled =
                *settled_secs.get_or_insert_with(|| spring_secs_to_cover(spring, SETTLED_FRACTION));
            let to_rest = settled / out_rate + REST_SECS;
            let to_rest_at_normal = settled + REST_SECS;
            if free_secs < to_rest.min(to_rest_at_normal) {
                let across = after.start - before.end;
                transitions[index].lead_secs = transitions[index].lead_secs.max(across);
                transitions[index].hold_secs = across;
                // The move in starts as the zoom before ends, so that gap is
                // room for a slowed zoom to land in, as an early start is.
                let chosen = after.transition_speed(ZoomSide::In);
                if lead_in_secs <= 0.0
                    && across > 0.0
                    && chosen < f64::from(transitions[index].into)
                {
                    let to_land = landing_secs() / (after.end - after.start + across);
                    transitions[index].into = chosen.max(to_land.min(1.0)) as f32;
                }
                continue;
            }
            if free_secs < to_rest {
                // Room for a normal zoom-out to land and rest, but not for
                // one this slow: it runs at the speed that just fits.
                out_rate = settled / (free_secs - REST_SECS);
                transitions[index - 1].after = out_rate as f32;
            }
        }
        let slower = f64::from(transitions[index].into);
        let easing_secs = (out_rate / slower).ln() / omega;
        if easing_secs.is_finite() && easing_secs > 0.0 {
            transitions[index - 1].yield_secs = moves_from - easing_secs - STEP_MS / 1000.0;
            transitions[index - 1].yield_rate = transitions[index].into;
        }
    }
    (transitions, paced)
}

/// Share of the way from the middle of a kept picture to its edge that the
/// pointer may go before the camera leaves for the next zoom. Under one, so
/// that the move begins before the pointer reaches the edge.
const KEPT_PICTURE_SHARE: f64 = 0.8;

/// The part of the frame a zoom's framing shows, as the renderer lays it out
/// from the amount and the centre.
struct KeptPicture {
    middle: (f64, f64),
    reach: f64,
}

impl KeptPicture {
    fn new(targets: &StepTargets) -> Self {
        let amount = f64::from(targets.amount).max(1.0);
        let middle = |center: f32| (f64::from(center) * (amount - 1.0) + 0.5) / amount;
        Self {
            middle: (middle(targets.center.x), middle(targets.center.y)),
            reach: 0.5 / amount * KEPT_PICTURE_SHARE,
        }
    }

    fn keeps(&self, pointer: (f64, f64)) -> bool {
        (pointer.0 - self.middle.0).abs() <= self.reach
            && (pointer.1 - self.middle.1).abs() <= self.reach
    }
}

/// Whether a segment is ever active: one that ends where it starts or before,
/// or has a bound that is not a number, is not.
fn can_play(segment: &ZoomSegment) -> bool {
    segment.end > segment.start
}

/// Share of a zoom that counts as landed for the slow-segment clamp.
const LANDING_FRACTION: f32 = 0.9;

/// Share of a zoom-out after which the picture reads as still: within a
/// fifth of a percent of the way, two pixels of a 1080p frame's edge for a
/// zoom from 2x.
const SETTLED_FRACTION: f32 = 0.998;

/// How long the full frame has to hold, once the zoom-out has settled, for
/// the gap between two zooms to read as a rest and not as a bounce.
const REST_SECS: f64 = 0.2;

fn spring_landing_secs(spring: ScreenMovementSpring) -> f64 {
    spring_secs_to_cover(spring, LANDING_FRACTION)
}

/// Seconds the project's zoom spring takes, at normal speed, to cover
/// `fraction` of a step from rest, measured on the same 8 ms steps the
/// timeline integrates with.
fn spring_secs_to_cover(spring: ScreenMovementSpring, fraction: f32) -> f64 {
    const MAX_STEPS: usize = 2_000;
    let mut sim = SpringMassDamperSimulation::new(SpringMassDamperSimulationConfig {
        tension: spring.stiffness,
        mass: spring.mass,
        friction: spring.damping,
    });
    sim.set_position(XY::new(0.0, 0.0));
    sim.set_velocity(XY::new(0.0, 0.0));
    sim.set_target_position(XY::new(1.0, 0.0));
    for step in 1..=MAX_STEPS {
        sim.run(STEP_MS as f32);
        if sim.position.x >= fraction {
            return step as f64 * STEP_MS / 1000.0;
        }
    }
    MAX_STEPS as f64 * STEP_MS / 1000.0
}

#[cfg(test)]
mod curves;

#[cfg(test)]
mod tests {
    use cap_project::{
        BackgroundConfiguration, ClipTransition, ClipTransitionType, CursorClickEvent,
        CursorMoveEvent, GlideDirection, StyleOverrides, StyleSegment, TimelineSegment, ZoomMode,
    };

    use super::*;

    fn manual_segment(start: f64, end: f64, amount: f64, x: f64, y: f64) -> ZoomSegment {
        ZoomSegment {
            start,
            end,
            amount,
            mode: ZoomMode::Manual {
                x: x as f32,
                y: y as f32,
            },
            glide_direction: GlideDirection::default(),
            glide_speed: 0.5,
            instant_animation: false,
            in_speed: 1.0,
            out_speed: 1.0,
            instant_in: false,
            instant_out: false,
            separate_transition_speeds: false,
            edge_snap_ratio: 0.25,
        }
    }

    fn auto_segment(start: f64, end: f64, amount: f64) -> ZoomSegment {
        ZoomSegment {
            mode: ZoomMode::Auto,
            ..manual_segment(start, end, amount, 0.5, 0.5)
        }
    }

    fn move_event(time_ms: f64, x: f64, y: f64) -> CursorMoveEvent {
        CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "default".to_string(),
            time_ms,
            x,
            y,
        }
    }

    fn click_event(time_ms: f64) -> CursorClickEvent {
        CursorClickEvent {
            active_modifiers: vec![],
            cursor_num: 0,
            cursor_id: "default".to_string(),
            time_ms,
            down: true,
        }
    }

    fn timeline_for(
        segments: &[ZoomSegment],
        cursor: &CursorEvents,
        duration: f64,
    ) -> ZoomTransformTimeline {
        ZoomTransformTimeline::new(
            segments,
            None,
            cursor,
            ScreenMovementSpring::default(),
            duration,
            None,
        )
    }

    fn precomputed(
        segments: &[ZoomSegment],
        spring: ScreenMovementSpring,
        duration: f64,
    ) -> ZoomTransformTimeline {
        let mut timeline = ZoomTransformTimeline::new(
            segments,
            None,
            &CursorEvents::default(),
            spring,
            duration,
            None,
        );
        timeline.precompute();
        timeline
    }

    fn amount_at(timeline: &ZoomTransformTimeline, secs: f64) -> f32 {
        timeline.samples[(secs * 1000.0 / STEP_MS).round() as usize].amount
    }

    fn early(spring: ScreenMovementSpring) -> ScreenMovementSpring {
        ScreenMovementSpring {
            start_zooms_early: true,
            ..spring
        }
    }

    /// Seconds from `start` until the amount first covers `fraction` of the
    /// way to `target`, and the highest amount reached.
    fn rise(
        timeline: &ZoomTransformTimeline,
        start: f64,
        target: f32,
        fraction: f32,
    ) -> (f64, f32) {
        let threshold = 1.0 + (target - 1.0) * fraction;
        let first = timeline
            .samples
            .iter()
            .position(|sample| sample.amount >= threshold)
            .unwrap();
        let peak = timeline
            .samples
            .iter()
            .map(|sample| sample.amount)
            .fold(f32::MIN, f32::max);
        (first as f64 * STEP_MS / 1000.0 - start, peak)
    }

    fn timeline_with_rule(
        segments: &[ZoomSegment],
        cursor: &CursorEvents,
        spring: ScreenMovementSpring,
        duration: f64,
        rule: FollowRule,
    ) -> ZoomTransformTimeline {
        let mut timeline = ZoomTransformTimeline::new_for_recording_clip(
            segments,
            None,
            cursor,
            spring,
            duration,
            CursorCropMaps {
                base: None,
                styles: Vec::new(),
            },
            RecordingClipSelection {
                recording_clip: None,
                prefer_outgoing: false,
            },
            rule,
            None,
        );
        timeline.precompute();
        timeline
    }

    #[test]
    fn cursor_visibility_break_does_not_aim_zoom_at_the_hidden_marker() {
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.999, 0.8), move_event(1000.0, -1.0, -1.0)],
            clicks: vec![],
        };
        for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
            let clusters = build_clusters(&cursor, true, 0.0, 2.0, 2.0, None, rule);
            assert_eq!(clusters.len(), 1);
            assert!((clusters[0].center().0 - 0.999).abs() < 1e-6);
        }
    }

    #[test]
    fn time_weighted_follow_frames_where_the_cursor_dwells() {
        // The cursor rests at x 0.30 for two seconds and flicks to 0.40 and
        // back in a tenth of a second, all inside one cluster box. The box
        // middle sits halfway; the time-weighted centre stays at the rest.
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.30, 0.5),
                move_event(2000.0, 0.40, 0.5),
                move_event(2100.0, 0.30, 0.5),
            ],
            clicks: vec![],
        };
        let middle = build_clusters(&cursor, true, 0.5, 4.0, 2.0, None, FollowRule::BoxMiddle);
        let weighted = build_clusters(&cursor, true, 0.5, 4.0, 2.0, None, FollowRule::TimeWeighted);
        assert_eq!((middle.len(), weighted.len()), (1, 1));
        assert!((middle[0].center().0 - 0.35).abs() < 1e-9);
        // 0.30 from 0.5 s to 2.0 s and from 2.1 s for the 100 ms hold; 0.40
        // for 100 ms.
        let expected = (0.30 * 1600.0 + 0.40 * 100.0) / 1700.0;
        assert!(
            (weighted[0].center().0 - expected).abs() < 1e-3,
            "weighted centre {:?}",
            weighted[0].center()
        );
    }

    #[test]
    fn time_weighted_follow_boxes_are_about_half_the_view() {
        // At 2x the view shows half the frame. A 0.30 tall sweep fits the
        // 0.35 tall box of the box-middle rule but not the 0.275 tall
        // time-weighted box, which re-aims instead.
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.5, 0.35), move_event(1000.0, 0.5, 0.65)],
            clicks: vec![],
        };
        let middle = build_clusters(&cursor, true, 0.0, 3.0, 2.0, None, FollowRule::BoxMiddle);
        let weighted = build_clusters(&cursor, true, 0.0, 3.0, 2.0, None, FollowRule::TimeWeighted);
        assert_eq!(middle.len(), 1);
        assert_eq!(weighted.len(), 2);
        assert!((weighted[1].center().1 - 0.65).abs() < 1e-9);
    }

    #[test]
    fn time_weighted_follow_starts_a_segment_on_its_first_instant() {
        // 0.4 s is exactly a precompute step. Under the time-weighted rule
        // the zoom is already moving on that step; the box-middle rule
        // treats the start as exclusive and waits a step.
        let segments = [manual_segment(0.4, 2.0, 2.0, 0.5, 0.5)];
        let cursor = CursorEvents::default();
        let spring = ScreenMovementSpring::NEW_PROJECT;
        let middle = timeline_with_rule(&segments, &cursor, spring, 3.0, FollowRule::BoxMiddle);
        let weighted =
            timeline_with_rule(&segments, &cursor, spring, 3.0, FollowRule::TimeWeighted);
        assert_eq!(amount_at(&middle, 0.4), 1.0);
        assert!(amount_at(&weighted, 0.4) > 1.0);
        assert!(
            (amount_at(&weighted, 0.4) - amount_at(&middle, 0.408)).abs() < 1e-6,
            "the response is the same, one step earlier"
        );
    }

    #[test]
    fn new_project_zoom_is_quicker_without_overshoot() {
        // New projects reach 90% of a zoom by about 290 ms with no
        // overshoot; saved projects keep the old spring, about 383 ms.
        let segments = [manual_segment(0.5, 6.0, 2.0, 0.5, 0.5)];
        let fresh = precomputed(&segments, ScreenMovementSpring::NEW_PROJECT, 6.0);
        let (t90, peak) = rise(&fresh, 0.5, 2.0, 0.9);
        assert!((0.28..=0.30).contains(&t90), "new project t90 {t90}");
        assert!(peak <= 2.0 + 2e-3, "new project overshoot {peak}");

        let saved = precomputed(&segments, ScreenMovementSpring::default(), 6.0);
        let (t90, _) = rise(&saved, 0.5, 2.0, 0.9);
        assert!((0.37..=0.40).contains(&t90), "saved project t90 {t90}");
    }

    #[test]
    fn early_zooms_start_ahead_of_their_segment_only_when_on() {
        let segments = [manual_segment(1.0, 3.0, 2.0, 0.3, 0.6)];
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            let on_time = precomputed(&segments, spring, 5.0);
            let early_zoom = precomputed(&segments, early(spring), 5.0);

            assert_eq!(amount_at(&on_time, 0.96), 1.0);
            assert_eq!(amount_at(&early_zoom, 0.6), 1.0);
            assert!(amount_at(&early_zoom, 0.8) > 1.0);
            assert!(amount_at(&early_zoom, 1.0) > amount_at(&on_time, 1.0) + 0.3);
            // Zooming out is not moved: both leave at the segment end.
            assert!((amount_at(&early_zoom, 2.96) - amount_at(&on_time, 2.96)).abs() < 1e-3);
            for secs in [3.2, 3.5, 4.0, 4.9] {
                assert!(
                    (amount_at(&early_zoom, secs) - amount_at(&on_time, secs)).abs() < 1e-3,
                    "{secs}"
                );
            }
        }
    }

    #[test]
    fn early_zooms_near_the_start_still_animate_in() {
        // Starts before, at and after the lead-in all open unzoomed, and a
        // start just past the lead-in moves like one just inside it.
        let spring = early(ScreenMovementSpring::NEW_PROJECT);
        for start in [0.0, 0.2, 0.35, 0.36, 0.5] {
            let timeline = precomputed(&[manual_segment(start, 3.0, 2.0, 0.5, 0.5)], spring, 4.0);
            assert_eq!(timeline.samples[0].amount, 1.0, "start {start}");
            assert!(amount_at(&timeline, 0.016) < 1.1, "start {start}");
        }
        let at_lead = precomputed(&[manual_segment(0.35, 3.0, 2.0, 0.5, 0.5)], spring, 4.0);
        let after_lead = precomputed(&[manual_segment(0.36, 3.0, 2.0, 0.5, 0.5)], spring, 4.0);
        assert!((amount_at(&at_lead, 0.6) - amount_at(&after_lead, 0.616)).abs() < 0.05);
    }

    #[test]
    fn early_zooms_keep_instant_cuts_and_seek_like_playback() {
        let mut instant = manual_segment(1.0, 3.0, 2.0, 0.5, 0.5);
        instant.instant_animation = true;
        assert_samples_identical(
            &precomputed(&[instant.clone()], ScreenMovementSpring::NEW_PROJECT, 4.0),
            &precomputed(&[instant], early(ScreenMovementSpring::NEW_PROJECT), 4.0),
        );

        let segments = [
            manual_segment(1.0, 2.0, 2.0, 0.2, 0.2),
            manual_segment(2.2, 3.0, 1.5, 0.8, 0.8),
        ];
        let full = precomputed(&segments, early(ScreenMovementSpring::NEW_PROJECT), 4.0);
        let mut lazy = ZoomTransformTimeline::new(
            &segments,
            None,
            &CursorEvents::default(),
            early(ScreenMovementSpring::NEW_PROJECT),
            4.0,
            None,
        );
        for secs in [2.5_f32, 0.4, 3.9, 1.1] {
            lazy.ensure_precomputed_until(secs);
            assert_eq!(lazy.sample(secs).bounds, full.sample(secs).bounds, "{secs}");
        }
    }

    fn project_with_crop_styles(
        zoom_segments: Vec<ZoomSegment>,
        style_segments: Vec<StyleSegment>,
    ) -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments,
                scene_segments: Vec::new(),
                style_segments,
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            }),
            ..Default::default()
        }
    }

    fn crop_style(start: f64, end: f64, track: u32, crop: Option<Crop>) -> StyleSegment {
        StyleSegment {
            start,
            end,
            track,
            overrides: StyleOverrides {
                background: Some(BackgroundConfiguration {
                    crop,
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn assert_samples_identical(left: &ZoomTransformTimeline, right: &ZoomTransformTimeline) {
        assert_eq!(left.samples.len(), right.samples.len());
        for (index, (left, right)) in left.samples.iter().zip(&right.samples).enumerate() {
            assert_eq!(
                [left.amount, left.center.x, left.center.y, left.activity].map(f32::to_bits),
                [right.amount, right.center.x, right.center.y, right.activity].map(f32::to_bits),
                "sample {index}"
            );
            assert_eq!(left.snapped, right.snapped, "sample {index}");
        }
    }

    fn follow_center(focus: (f64, f64)) -> XY<f32> {
        let (x, y) = SegmentBounds::calculate_follow_center(focus, 0.25);
        XY::new(x as f32, y as f32)
    }

    fn project_for_zoom_reuse() -> ProjectConfiguration {
        let mut project = project_with_crop_styles(
            vec![auto_segment(0.5, 18.0, 2.0)],
            vec![crop_style(3.0, 8.0, 0, None)],
        );
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments = vec![
            TimelineSegment {
                end: 10.0,
                timescale: 1.0,
                ..Default::default()
            },
            TimelineSegment {
                recording_clip: 1,
                start: 5.0,
                end: 15.0,
                timescale: 1.0,
                ..Default::default()
            },
        ];
        timeline.transitions.push(ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::CrossFade,
            duration: 0.5,
        });
        timeline.text_segments.push(
            serde_json::from_value(serde_json::json!({
                "start": 4.0, "end": 5.0, "layout": "fullscreen"
            }))
            .unwrap(),
        );
        project
    }

    #[test]
    fn narrowed_time_maps_match_full_scans_at_boundaries_and_overlaps() {
        let span = |start, end, clip| TimeMapSegment {
            timeline_start: start,
            timeline_end: end,
            recording_start: -0.0,
            recording_end: (end - start) * 1.5,
            timescale: 1.5,
            recording_clip: clip,
        };
        for map in [
            vec![],
            vec![span(0.0, 2.0, 0)],
            vec![span(0.0, 4.0, 0), span(3.0, 7.0, 1), span(6.0, 10.0, 0)],
            vec![span(0.0, 10.0, 0), span(1.0, 3.0, 1)],
            vec![span(3.0, 5.0, 1), span(0.0, 4.0, 0)],
            vec![span(0.0, 3.0, 0), span(0.0, 4.0, 1)],
            vec![span(0.0, 2.0, 0), span(3.0, 4.0, 1)],
            vec![
                span(0.0, 2.0, 0),
                TimeMapSegment {
                    timescale: 0.0,
                    ..span(2.0, 4.0, 0)
                },
                span(4.0, 6.0, 1),
            ],
            vec![span(0.0, f64::INFINITY, 0)],
            vec![span(f64::NAN, 4.0, 0)],
        ] {
            let ordered = ordered_time_map(&map);
            let mut queries = vec![
                f64::NEG_INFINITY,
                -1.0,
                -0.0,
                0.0,
                1.5,
                3.5,
                8.0,
                20.0,
                f64::INFINITY,
                f64::NAN,
            ];
            for segment in &map {
                for boundary in [segment.timeline_start, segment.timeline_end] {
                    queries.extend([boundary.next_down(), boundary, boundary.next_up()]);
                }
            }
            for query in queries {
                let selected = time_map_at(&map, query, ordered);
                if !ordered || !query.is_finite() {
                    assert!(std::ptr::eq(selected, map.as_slice()));
                }
                for clip in [None, Some(0), Some(1), Some(99)] {
                    for outgoing in [false, true] {
                        let expected = map_timeline_to_recording_secs(&map, query, clip, outgoing);
                        let actual =
                            map_timeline_to_recording_secs(selected, query, clip, outgoing);
                        if expected.is_nan() {
                            assert!(actual.is_nan());
                        } else {
                            assert_eq!(
                                actual.to_bits(),
                                expected.to_bits(),
                                "query {query}, clip {clip:?}, outgoing {outgoing}"
                            );
                        }
                    }
                }
            }
        }
        let map = [span(0.0, 2.0, 0), span(2.0, 4.0, 1), span(4.0, 6.0, 0)];
        assert_eq!(time_map_at(&map, 3.0, ordered_time_map(&map)).len(), 1);
    }

    #[test]
    fn indexed_mapping_preserves_complete_zoom_simulation_samples() {
        let project = project_for_zoom_reuse();
        let duration = project.timeline.as_ref().unwrap().duration();
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.1, 0.2),
                move_event(5000.0, 0.4, 0.8),
                move_event(10000.0, 0.8, 0.3),
                move_event(20000.0, 0.2, 0.6),
            ],
            clicks: vec![click_event(4500.0), click_event(11000.0)],
        };
        for clip in [0, 1] {
            for outgoing in [false, true] {
                let build = || {
                    if outgoing {
                        ZoomTransformTimeline::from_project_for_outgoing_clip(
                            &project,
                            &cursor,
                            duration,
                            XY::new(1920, 1080),
                            None,
                            clip,
                        )
                    } else {
                        ZoomTransformTimeline::from_project_for_clip(
                            &project,
                            &cursor,
                            duration,
                            XY::new(1920, 1080),
                            None,
                            clip,
                        )
                    }
                };
                let mut expected = build();
                expected.time_map_ordered = false;
                let mut actual = build();
                assert!(actual.time_map_ordered);
                expected.precompute();
                actual.precompute();
                assert_samples_identical(&expected, &actual);
            }
        }
    }

    #[test]
    fn unrelated_project_edits_preserve_incoming_and_outgoing_zoom_samples() {
        let project = project_for_zoom_reuse();
        let mut edited = project.clone();
        edited.background.padding = 24.0;
        edited.camera.rounding = 0.75;
        edited.cursor.size = 150;
        let timeline = edited.timeline.as_mut().unwrap();
        timeline.segments[0].name = Some("Intro".to_string());
        timeline.segments[0].volume = Some(0.5);
        timeline.text_segments[0].content = "Edited title".to_string();
        timeline.style_segments[0]
            .overrides
            .background
            .as_mut()
            .unwrap()
            .rounding = 12.0;
        let screen = XY::new(1000, 1000);
        assert!(ZoomTransformTimeline::project_inputs_match(
            &project, &edited, screen, None
        ));

        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.2, 0.8),
                move_event(4000.0, 0.4, 0.3),
                move_event(10000.0, 0.9, 0.7),
                move_event(18000.0, 0.3, 0.2),
            ],
            clicks: vec![click_event(1000.0), click_event(7000.0)],
        };
        let duration = project.timeline.as_ref().unwrap().duration();
        for recording_clip in [0, 1] {
            for outgoing in [false, true] {
                let build = |project| {
                    ZoomTransformTimeline::from_project_for_recording_clip(
                        project,
                        &cursor,
                        duration,
                        screen,
                        None,
                        Some(recording_clip),
                        outgoing,
                    )
                };
                let mut retained = build(&project);
                retained.ensure_precomputed_until(5.0);
                let mut rebuilt = build(&edited);
                for time in [9.0, 4.0, 0.0, 17.0, duration as f32] {
                    retained.ensure_precomputed_until(time);
                    rebuilt.ensure_precomputed_until(time);
                    assert_samples_identical(&retained, &rebuilt);
                    assert_eq!(retained.sample(time).bounds, rebuilt.sample(time).bounds);
                }
            }
        }
    }

    #[test]
    fn zoom_inputs_invalidate_when_framing_or_timing_changes() {
        let project = project_for_zoom_reuse();
        let changes: [fn(&mut ProjectConfiguration); 10] = [
            |project| project.timeline.as_mut().unwrap().zoom_segments[0].amount = 3.0,
            |project| project.screen_movement_spring.stiffness += 1.0,
            |project| project.screen_motion_version = cap_project::SCREEN_MOTION_VERSION,
            |project| {
                project.background.crop = Some(Crop {
                    position: XY::new(100, 0),
                    size: XY::new(500, 1000),
                });
            },
            |project| {
                project.timeline.as_mut().unwrap().style_segments[0]
                    .overrides
                    .background
                    .as_mut()
                    .unwrap()
                    .crop = Some(Crop {
                    position: XY::new(0, 100),
                    size: XY::new(1000, 500),
                });
            },
            |project| {
                let segment = &mut project.timeline.as_mut().unwrap().segments[0];
                segment.start += 1.0;
                segment.end += 1.0;
            },
            |project| project.timeline.as_mut().unwrap().segments[0].timescale = 2.0,
            |project| project.timeline.as_mut().unwrap().segments[0].recording_clip = 1,
            |project| project.timeline.as_mut().unwrap().transitions[0].duration = 0.75,
            |project| {
                project.timeline.as_mut().unwrap().text_segments.push(
                    serde_json::from_value(serde_json::json!({
                        "start": 12.0, "end": 14.0, "layout": "fullscreen"
                    }))
                    .unwrap(),
                );
            },
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let mut edited = project.clone();
            change(&mut edited);
            assert!(
                !ZoomTransformTimeline::project_inputs_match(
                    &project,
                    &edited,
                    XY::new(1000, 1000),
                    None
                ),
                "change {index} reused stale zoom samples"
            );
        }
    }

    #[test]
    fn empty_zoom_tracks_still_refresh_outgoing_timeline_availability() {
        let mut before = project_for_zoom_reuse();
        before.timeline.as_mut().unwrap().zoom_segments.clear();
        let mut after = before.clone();
        after.timeline.as_mut().unwrap().transitions.clear();
        let screen = XY::new(1000, 1000);

        assert!(!ZoomTransformTimeline::project_inputs_match(
            &before, &after, screen, None
        ));
        assert!(!ZoomTransformTimeline::project_inputs_match(
            &after, &before, screen, None
        ));
        let no_transitions = after.clone();
        after.background.padding = 24.0;
        assert!(ZoomTransformTimeline::project_inputs_match(
            &no_transitions,
            &after,
            screen,
            None
        ));
    }

    #[test]
    fn style_crop_retargets_auto_focus_at_start_and_restores_at_end() {
        let project = project_with_crop_styles(
            vec![auto_segment(0.5, 9.0, 2.0)],
            vec![crop_style(
                2.0,
                5.0,
                0,
                Some(Crop {
                    position: XY::new(0, 500),
                    size: XY::new(1000, 500),
                }),
            )],
        );
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.5, 0.75)],
            clicks: Vec::new(),
        };
        let mut timeline =
            ZoomTransformTimeline::from_project(&project, &cursor, 10.0, XY::new(1000, 1000));
        for (time, expected_y) in [(1.999, 0.75), (2.0, 0.5), (4.999, 0.5), (5.0, 0.75)] {
            assert_eq!(
                timeline.targets_at(time, XY::new(0.5, 0.5)).center,
                follow_center((0.5, expected_y)),
                "focus at {time}"
            );
        }
        timeline.precompute();
        let centered = SegmentBounds::from_amount_center(2.0, XY::new(0.5, 0.5));
        assert!((timeline.sample(4.5).bounds.top_left.y - centered.top_left.y).abs() < 1e-3);
        let bottom = SegmentBounds::from_amount_center(2.0, XY::new(0.5, 1.0));
        assert!((timeline.sample(7.5).bounds.top_left.y - bottom.top_left.y).abs() < 1e-3);
    }

    #[test]
    fn style_crop_focus_matches_model_precedence_and_explicit_crop_removal() {
        let bottom = Crop {
            position: XY::new(0, 500),
            size: XY::new(1000, 500),
        };
        let left = Crop {
            position: XY::new(0, 0),
            size: XY::new(500, 1000),
        };
        let mut disabled = crop_style(0.0, 10.0, 99, Some(left.clone()));
        disabled.enabled = false;
        let project = ProjectConfiguration {
            background: BackgroundConfiguration {
                crop: Some(left.clone()),
                ..Default::default()
            },
            ..project_with_crop_styles(
                vec![auto_segment(0.0, 9.0, 2.0)],
                vec![
                    crop_style(2.0, 6.0, 2, Some(bottom.clone())),
                    crop_style(3.0, 7.0, 0, None),
                    crop_style(1.0, 8.0, 2, Some(left.clone())),
                    crop_style(2.0, 4.0, 2, None),
                    crop_style(0.0, 9.0, 1, Some(left.clone())),
                    crop_style(-0.0, 9.0, 1, Some(bottom.clone())),
                    disabled,
                    crop_style(-1.0, 10.0, 99, None),
                    crop_style(0.0, f64::INFINITY, 99, None),
                    StyleSegment {
                        end: 10.0,
                        track: 99,
                        overrides: StyleOverrides {
                            camera_only_padding: Some(20.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ],
            )
        };
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.4, 0.75)],
            clicks: Vec::new(),
        };
        let timeline =
            ZoomTransformTimeline::from_project(&project, &cursor, 10.0, XY::new(1000, 1000));
        for time in [0.5, 1.0, 1.999, 2.0, 3.0, 4.0, 6.0, 7.0, 8.0, 9.0] {
            let resolved = project.style_at(time);
            let crop = resolved
                .background
                .crop
                .as_ref()
                .and_then(|crop| CursorCropMap::from_crop(crop, XY::new(1000, 1000)));
            let reference = ZoomTransformTimeline::new(
                &project.timeline.as_ref().unwrap().zoom_segments,
                project.timeline.as_ref(),
                &cursor,
                project.screen_movement_spring,
                10.0,
                crop,
            );
            assert_eq!(
                timeline.targets_at(time, XY::new(0.5, 0.5)).center,
                reference.targets_at(time, XY::new(0.5, 0.5)).center,
                "style precedence at {time}"
            );
        }
        let Some(ZoomClusters::Styled { variants, .. }) = &timeline.clusters[0] else {
            panic!("Crop styles must produce timed cluster variants");
        };
        assert_eq!(variants.len(), 3);
    }

    #[test]
    fn style_crop_rebuilds_cluster_dead_zones_in_content_space() {
        let project = project_with_crop_styles(
            vec![auto_segment(0.5, 8.0, 2.0)],
            vec![crop_style(
                1.0,
                6.0,
                0,
                Some(Crop {
                    position: XY::new(250, 0),
                    size: XY::new(500, 1000),
                }),
            )],
        );
        let cursor = CursorEvents {
            moves: vec![move_event(1000.0, 0.4, 0.5), move_event(2000.0, 0.6, 0.5)],
            clicks: Vec::new(),
        };
        let timeline =
            ZoomTransformTimeline::from_project(&project, &cursor, 10.0, XY::new(1000, 1000));
        let expected = SegmentBounds::calculate_follow_center((0.3, 0.5), 0.25);
        assert!(
            (f64::from(timeline.targets_at(1.5, XY::new(0.5, 0.5)).center.x) - expected.0).abs()
                < 1e-6
        );
        let base = timeline_for(
            &project.timeline.as_ref().unwrap().zoom_segments,
            &cursor,
            10.0,
        );
        assert_eq!(
            base.targets_at(1.5, XY::new(0.5, 0.5)).center,
            follow_center((0.5, 0.5))
        );
    }

    #[test]
    fn style_crop_uses_output_time_with_trimmed_and_transitioning_recordings() {
        let mut project = project_with_crop_styles(
            vec![auto_segment(0.5, 5.0, 2.0)],
            vec![crop_style(
                1.0,
                4.0,
                0,
                Some(Crop {
                    position: XY::new(0, 500),
                    size: XY::new(1000, 500),
                }),
            )],
        );
        let config = project.timeline.as_mut().unwrap();
        config.segments = vec![
            TimelineSegment {
                recording_clip: 0,
                timescale: 2.0,
                start: 10.0,
                end: 14.0,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            },
            TimelineSegment {
                recording_clip: 0,
                timescale: 1.0,
                start: 30.0,
                end: 34.0,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            },
        ];
        config.transitions = vec![ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::CrossFade,
            duration: 0.5,
        }];
        let cursor = CursorEvents {
            moves: vec![
                move_event(11000.0, 0.5, 0.75),
                move_event(30000.0, 0.5, 0.1),
            ],
            clicks: Vec::new(),
        };
        let incoming = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &cursor,
            6.0,
            XY::new(1000, 1000),
            None,
            0,
        );
        let outgoing = ZoomTransformTimeline::from_project_for_outgoing_clip(
            &project,
            &cursor,
            6.0,
            XY::new(1000, 1000),
            None,
            0,
        );
        assert_eq!(
            incoming.targets_at(0.999, XY::new(0.5, 0.5)).center,
            follow_center((0.5, 0.75))
        );
        assert_eq!(
            incoming.targets_at(1.0, XY::new(0.5, 0.5)).center,
            follow_center((0.5, 0.5))
        );
        assert_eq!(incoming.targets_at(1.75, XY::new(0.5, 0.5)).center.y, 0.0);
        assert_eq!(
            outgoing.targets_at(1.75, XY::new(0.5, 0.5)).center,
            follow_center((0.5, 0.5))
        );
    }

    #[test]
    fn crop_styles_preserve_manual_zoom_and_the_static_no_style_path() {
        let crop = Crop {
            position: XY::new(0, 500),
            size: XY::new(1000, 500),
        };
        let cursor = CursorEvents {
            moves: vec![move_event(1000.0, 0.3, 0.7), move_event(3000.0, 0.8, 0.9)],
            clicks: Vec::new(),
        };
        for (segments, styles) in [
            (vec![auto_segment(0.5, 8.0, 2.0)], Vec::new()),
            (
                vec![auto_segment(0.5, 8.0, 2.0)],
                vec![crop_style(1.0, 6.0, 0, Some(crop.clone()))],
            ),
            (
                vec![manual_segment(0.5, 8.0, 2.0, 0.2, 0.8)],
                vec![crop_style(1.0, 6.0, 0, None)],
            ),
            (Vec::new(), vec![crop_style(1.0, 6.0, 0, None)]),
        ] {
            let project = ProjectConfiguration {
                background: BackgroundConfiguration {
                    crop: Some(crop.clone()),
                    ..Default::default()
                },
                ..project_with_crop_styles(segments.clone(), styles)
            };
            let mut styled =
                ZoomTransformTimeline::from_project(&project, &cursor, 10.0, XY::new(1000, 1000));
            let mut reference = ZoomTransformTimeline::new(
                &segments,
                project.timeline.as_ref(),
                &cursor,
                project.screen_movement_spring,
                10.0,
                CursorCropMap::from_crop(&crop, XY::new(1000, 1000)),
            );
            assert!(
                styled
                    .clusters
                    .iter()
                    .all(|clusters| matches!(clusters, None | Some(ZoomClusters::Static(_))))
            );
            styled.precompute();
            reference.precompute();
            assert_samples_identical(&styled, &reference);
        }
    }

    /// The wait for the pointer between two zooms reads the pointer in the
    /// picture's own coordinates, through a style's crop as well, also when
    /// no zoom in the project is an auto zoom.
    #[test]
    fn the_wait_for_the_pointer_reads_it_through_a_style_crop() {
        let mut first = manual_segment(1.0, 3.0, 2.0, 0.5, 0.5);
        first.set_transition_speed(ZoomSide::In, ZoomSegment::TRANSITION_SPEED_FAST);
        let project = project_with_crop_styles(
            vec![first, manual_segment(3.5, 6.0, 2.0, 0.5, 0.5)],
            vec![crop_style(
                0.0,
                8.0,
                0,
                Some(Crop {
                    position: XY::new(0, 0),
                    size: XY::new(500, 1000),
                }),
            )],
        );
        // In the left half's picture the pointer sits at 0.64 across, inside
        // the first zoom's kept picture, until it moves to 0.8 at 3.2 s.
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.32, 0.5), move_event(3200.0, 0.4, 0.5)],
            clicks: Vec::new(),
        };
        let timeline =
            ZoomTransformTimeline::from_project(&project, &cursor, 8.0, XY::new(1000, 1000));
        let moves_on = (0..timeline.total_samples)
            .position(|step| {
                timeline
                    .targets_at(step as f64 * STEP_MS / 1000.0, XY::new(0.5, 0.5))
                    .segment
                    == Some(1)
            })
            .unwrap();
        let left = (3.2 * 1000.0 / STEP_MS).round() as usize;
        assert!(
            (left..=left + 1).contains(&moves_on),
            "moved on at step {moves_on}, the pointer left the picture at {left}"
        );
    }

    #[test]
    fn style_crop_boundaries_are_identical_during_playback_and_seeking() {
        let project = project_with_crop_styles(
            vec![
                auto_segment(0.5, 7.0, 2.0),
                manual_segment(7.0, 9.0, 3.0, 0.2, 0.8),
            ],
            vec![
                crop_style(
                    2.0,
                    5.0,
                    0,
                    Some(Crop {
                        position: XY::new(0, 500),
                        size: XY::new(1000, 500),
                    }),
                ),
                crop_style(3.0, 4.0, 1, None),
            ],
        );
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.4, 0.75),
                move_event(2500.0, 0.9, 0.1),
                move_event(5500.0, 0.2, 0.65),
            ],
            clicks: Vec::new(),
        };
        let build =
            || ZoomTransformTimeline::from_project(&project, &cursor, 10.0, XY::new(1000, 1000));
        let mut sequential = build();
        for frame in 0..=600 {
            sequential.ensure_precomputed_until(frame as f32 / 60.0);
        }
        let mut seeked = build();
        for time in [7.75, 2.0, 1.999, 5.0, 3.0, 4.0, 9.0, 0.0, 10.0] {
            seeked.ensure_precomputed_until(time);
            let expected = sequential.sample(time);
            let actual = seeked.sample(time);
            assert_eq!(actual.bounds, expected.bounds, "seek to {time}");
            assert_eq!(actual.t.to_bits(), expected.t.to_bits(), "seek to {time}");
        }
        assert_samples_identical(&sequential, &seeked);
    }

    #[test]
    fn empty_zoom_timeline_stays_constant_without_precompute_work() {
        let mut timeline = timeline_for(&[], &CursorEvents::default(), 60.0 * 60.0);
        for seconds in [
            f32::NEG_INFINITY,
            -1.0,
            -0.0,
            0.0,
            0.5,
            60.0 * 60.0,
            f32::MAX,
            f32::INFINITY,
            f32::NAN,
        ] {
            timeline.ensure_precomputed_until(seconds);
            timeline.precompute();
            let sample = timeline.sample(seconds);
            assert_eq!(
                [
                    sample.t,
                    sample.bounds.top_left.x,
                    sample.bounds.top_left.y,
                    sample.bounds.bottom_right.x,
                    sample.bounds.bottom_right.y,
                ]
                .map(f64::to_bits),
                [0.0, 0.0, 0.0, 1.0, 1.0].map(f64::to_bits)
            );
            assert!(!timeline.snapped_within(seconds, 0.0));
        }

        assert!(timeline.state.is_none());
    }

    /// Max |value delta| and |slope delta| between adjacent 8ms sample
    /// intervals across the whole precomputed range, measured on the VISIBLE
    /// viewport rect (bounds corners + amount), not the latent channels: the
    /// center channel deliberately snaps to its target while the amount sits
    /// at identity (free pre-aim, geometrically invisible), and bounds are
    /// what the renderer — and the motion-blur velocity analysis — consume.
    fn max_step_discontinuities(timeline: &ZoomTransformTimeline) -> (f64, f64) {
        let step_secs = STEP_MS / 1000.0;
        let values: Vec<[f64; 5]> = timeline
            .samples
            .iter()
            .map(|s| {
                let bounds = SegmentBounds::from_amount_center(
                    f64::from(s.amount),
                    XY::new(f64::from(s.center.x), f64::from(s.center.y)),
                );
                [
                    f64::from(s.amount),
                    bounds.top_left.x,
                    bounds.top_left.y,
                    bounds.bottom_right.x,
                    bounds.bottom_right.y,
                ]
            })
            .collect();

        let mut max_value_jump = 0.0f64;
        let mut max_slope_jump = 0.0f64;
        for window in values.windows(3) {
            for ((v0, v1), v2) in window[0].iter().zip(&window[1]).zip(&window[2]) {
                let slope_a = (v1 - v0) / step_secs;
                let slope_b = (v2 - v1) / step_secs;
                max_value_jump = max_value_jump.max((v1 - v0).abs()).max((v2 - v1).abs());
                max_slope_jump = max_slope_jump.max((slope_b - slope_a).abs());
            }
        }
        (max_value_jump, max_slope_jump)
    }

    fn assert_viewport_in_bounds(zoom: &InterpolatedZoom, context: &str) {
        // The display rect must cover the full output on both axes; anything
        // less shows out-of-bounds background.
        assert!(
            zoom.bounds.top_left.x <= 1e-6 && zoom.bounds.top_left.y <= 1e-6,
            "{context}: top_left out of bounds: {:?}",
            zoom.bounds
        );
        assert!(
            zoom.bounds.bottom_right.x >= 1.0 - 1e-6 && zoom.bounds.bottom_right.y >= 1.0 - 1e-6,
            "{context}: bottom_right out of bounds: {:?}",
            zoom.bounds
        );
        assert!(
            zoom.display_amount() >= 1.0 - 1e-6,
            "{context}: amount below 1: {}",
            zoom.display_amount()
        );
        assert!(
            (0.0..=1.0).contains(&zoom.t),
            "{context}: t out of [0,1]: {}",
            zoom.t
        );
    }

    #[test]
    fn sequential_and_seek_precompute_are_identical() {
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.2, 0.3),
                move_event(1500.0, 0.8, 0.7),
                move_event(4000.0, 0.4, 0.9),
            ],
            clicks: vec![click_event(1200.0), click_event(3600.0)],
        };
        let segments = vec![
            auto_segment(1.0, 4.0, 2.0),
            manual_segment(6.0, 8.0, 3.0, 0.2, 0.8),
        ];

        let mut sequential = timeline_for(&segments, &cursor, 10.0);
        let mut chunk_time = 0.0f32;
        while chunk_time < 10.5 {
            sequential.ensure_precomputed_until(chunk_time);
            chunk_time += 0.037; // deliberately not a multiple of the step
        }
        sequential.precompute();

        let mut seeked = timeline_for(&segments, &cursor, 10.0);
        seeked.precompute();

        assert_eq!(sequential.samples.len(), seeked.samples.len());
        for (index, (a, b)) in sequential
            .samples
            .iter()
            .zip(seeked.samples.iter())
            .enumerate()
        {
            assert_eq!(a.amount.to_bits(), b.amount.to_bits(), "amount @ {index}");
            assert_eq!(
                a.center.x.to_bits(),
                b.center.x.to_bits(),
                "center.x @ {index}"
            );
            assert_eq!(
                a.center.y.to_bits(),
                b.center.y.to_bits(),
                "center.y @ {index}"
            );
            assert_eq!(
                a.activity.to_bits(),
                b.activity.to_bits(),
                "activity @ {index}"
            );
        }

        // Sampling backwards after a forward precompute is pure cache lookup
        // and must equal a fresh sample of the same time.
        let early = sequential.sample(1.5);
        let late = sequential.sample(9.0);
        let early_again = sequential.sample(1.5);
        assert_eq!(early.bounds, early_again.bounds);
        assert!(late.display_amount().is_finite());
    }

    #[test]
    fn velocity_is_continuous_across_segment_boundaries() {
        // The old easing scheme had C1 breaks at segment start/end that
        // required `segment_end_focus` patches; the spring must not. Bounds
        // derived from the default spring: |accel| <= (k*disp + c*v)/m with
        // disp <= 2, v <= ~7/s => ~300/s^2, i.e. slope deltas of at most
        // ~2.4/s between adjacent 8ms intervals. A duration-eased jump would
        // show up as a slope delta of tens per second.
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.7, 0.4)],
            clicks: vec![],
        };
        let segments = vec![
            auto_segment(1.0, 3.0, 3.0),
            manual_segment(3.5, 5.0, 2.0, 0.1, 0.9), // retarget mid-flight of the zoom-out
        ];
        let mut timeline = timeline_for(&segments, &cursor, 7.0);
        timeline.precompute();

        let (max_value_jump, max_slope_jump) = max_step_discontinuities(&timeline);
        assert!(
            max_value_jump < 0.1,
            "C0 violated: sample-to-sample jump {max_value_jump}"
        );
        assert!(
            max_slope_jump < 4.0,
            "velocity discontinuity across retargets: slope jump {max_slope_jump}/s"
        );
    }

    #[test]
    fn viewport_stays_in_bounds_for_all_t() {
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.02, 0.02),
                move_event(1000.0, 0.98, 0.03),
                move_event(2500.0, 0.97, 0.96),
                move_event(4000.0, 0.01, 0.99),
            ],
            clicks: vec![click_event(900.0), click_event(2400.0), click_event(3900.0)],
        };
        // Edge-hugging focus + manual corners + amounts up to 4x.
        let segments = vec![
            auto_segment(0.5, 4.5, 4.0),
            manual_segment(5.0, 6.0, 2.0, 0.0, 0.0),
            manual_segment(6.0, 7.0, 3.0, 1.0, 1.0),
        ];
        let mut timeline = timeline_for(&segments, &cursor, 9.0);
        timeline.precompute();

        let mut t = 0.0f32;
        while t <= 9.0 {
            let zoom = timeline.sample(t);
            assert_viewport_in_bounds(&zoom, &format!("t={t}"));
            t += 0.003; // off-grid sampling exercises the lerp too
        }
    }

    #[test]
    fn instant_segments_snap_without_spring() {
        let cursor = CursorEvents::default();
        let mut segment = manual_segment(1.0, 2.0, 2.5, 0.5, 0.5);
        segment.instant_animation = true;
        let mut timeline = timeline_for(&[segment], &cursor, 4.0);
        timeline.precompute();

        // One step into the segment the amount is already at target.
        let inside = timeline.sample(1.016);
        assert!(
            (inside.display_amount() - 2.5).abs() < 1e-4,
            "instant zoom-in did not snap: {}",
            inside.display_amount()
        );

        // One step past the end (still inside the +-100ms snap window) it is
        // already back at identity.
        let after = timeline.sample(2.016);
        assert!(
            (after.display_amount() - 1.0).abs() < 1e-4,
            "instant zoom-out did not snap: {}",
            after.display_amount()
        );

        assert!(timeline.snapped_within(0.95, 1.05));
        assert!(timeline.snapped_within(1.95, 2.05));
        assert!(!timeline.snapped_within(3.0, 4.0));
    }

    #[test]
    fn cluster_re_aim_is_smooth() {
        // Two click clusters far apart inside one long auto segment: the
        // target re-aims discretely, the sprung center must move smoothly.
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.1, 0.1),
                move_event(2000.0, 0.12, 0.12),
                move_event(5000.0, 0.9, 0.9),
                move_event(8000.0, 0.88, 0.88),
            ],
            clicks: vec![click_event(1000.0), click_event(6000.0)],
        };
        let segments = vec![auto_segment(0.5, 9.0, 2.0)];
        let mut timeline = timeline_for(&segments, &cursor, 10.0);
        timeline.precompute();

        let (max_value_jump, max_slope_jump) = max_step_discontinuities(&timeline);
        assert!(max_value_jump < 0.06, "re-aim value jump {max_value_jump}");
        assert!(max_slope_jump < 4.0, "re-aim slope jump {max_slope_jump}");

        // And it actually re-aims: early framing differs from late framing.
        let early = timeline.sample(3.0);
        let late = timeline.sample(8.9);
        assert!(
            (early.bounds.top_left.x - late.bounds.top_left.x).abs() > 0.05,
            "cluster re-aim never moved the framing"
        );
    }

    /// Raw-UV viewport of a sampled zoom: (left, top, size).
    fn visible_viewport(zoom: &InterpolatedZoom) -> (f64, f64, f64) {
        let amount = zoom.display_amount();
        (
            -zoom.bounds.top_left.x / amount,
            -zoom.bounds.top_left.y / amount,
            1.0 / amount,
        )
    }

    #[test]
    fn auto_zoom_uses_position_at_segment_start_over_earlier_movement() {
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.9, 0.9),
                move_event(2000.0, 0.1, 0.1),
                move_event(6000.0, 0.9, 0.9),
            ],
            clicks: Vec::new(),
        };
        for ordered in [false, true] {
            let clusters = build_clusters(
                &cursor,
                ordered,
                2.0,
                10.0,
                2.0,
                None,
                FollowRule::BoxMiddle,
            );
            assert_eq!(
                ClusterCenters::new(clusters).center_at(2000.0),
                Some((0.1, 0.1))
            );
        }
    }

    #[test]
    fn auto_zoom_keeps_idle_cursor_visible_until_movement_resumes() {
        for (recording_start, timescale) in [(0.0, 1.0), (10.0, 2.0)] {
            let segment = auto_segment(2.0, 10.0, 2.0);
            let mut project = project_with_crop_styles(vec![segment], Vec::new());
            project.timeline.as_mut().unwrap().segments = vec![TimelineSegment {
                recording_clip: 0,
                start: recording_start,
                end: recording_start + 12.0 * timescale,
                timescale,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            }];
            let cursor = CursorEvents {
                moves: vec![
                    move_event(recording_start * 1000.0, 0.1, 0.1),
                    move_event((recording_start + 6.0 * timescale) * 1000.0, 0.9, 0.9),
                ],
                clicks: Vec::new(),
            };
            let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                &project,
                &cursor,
                12.0,
                XY::new(1920, 1080),
                None,
                0,
            );
            timeline.precompute();

            for (time, position) in [(4.0, 0.1), (8.0, 0.9)] {
                let zoom = timeline.sample(time);
                let (left, top, size) = visible_viewport(&zoom);
                assert!(
                    (left..=left + size).contains(&position)
                        && (top..=top + size).contains(&position),
                    "cursor {position} outside viewport at {time}s: {zoom:?}, source start={recording_start}, speed={timescale}"
                );
            }
        }
    }

    #[test]
    fn hovering_into_a_corner_re_aims_without_a_click() {
        // Regression for the real-recording report: clicks early near the
        // center, then the cursor HOVERS (no click) into the bottom-right
        // corner mid-segment. All movement participates in clustering, so
        // leaving the dead-zone box must re-aim the camera and bring the
        // hovered corner into the settled viewport.
        let corner = (0.95, 0.9);
        let mut moves = Vec::new();
        for i in 0..50 {
            moves.push(move_event(i as f64 * 100.0, 0.5, 0.5));
        }
        for i in 0..=20 {
            let t = i as f64 / 20.0;
            moves.push(move_event(
                5000.0 + t * 1000.0,
                0.5 + (corner.0 - 0.5) * t,
                0.5 + (corner.1 - 0.5) * t,
            ));
        }
        for i in 1..=30 {
            moves.push(move_event(6000.0 + i as f64 * 200.0, corner.0, corner.1));
        }
        let cursor = CursorEvents {
            moves,
            clicks: vec![click_event(1500.0), click_event(2000.0)],
        };
        let segments = vec![auto_segment(1.0, 15.1, 2.0)];
        let mut timeline = timeline_for(&segments, &cursor, 16.0);
        timeline.precompute();

        // Two seconds after arriving in the corner the spring has settled.
        let settled = timeline.sample(8.0);
        let (left, top, size) = visible_viewport(&settled);
        assert!(
            corner.0 >= left && corner.0 <= left + size,
            "hovered corner x {} outside viewport [{left}, {}]",
            corner.0,
            left + size
        );
        assert!(
            corner.1 >= top && corner.1 <= top + size,
            "hovered corner y {} outside viewport [{top}, {}]",
            corner.1,
            top + size
        );

        // And the framing genuinely moved from the early click-cluster view.
        let early = timeline.sample(4.0);
        let (early_left, early_top, _) = visible_viewport(&early);
        assert!(
            (left - early_left).abs() > 0.1 || (top - early_top).abs() > 0.1,
            "camera never re-aimed toward the hovered corner"
        );
        assert_viewport_in_bounds(&settled, "corner hover settle");
    }

    #[test]
    fn hostile_cursor_data_never_breaks_the_timeline() {
        // Simulated/corrupted input: NaN and infinite coordinates, positions
        // far outside the crop (cursor on another monitor), and full-screen
        // teleports between consecutive events (automation tools). The
        // timeline must stay finite, in bounds and smooth throughout.
        let moves = vec![
            move_event(0.0, 0.5, 0.5),
            move_event(500.0, f64::NAN, 0.5),
            move_event(600.0, 0.5, f64::INFINITY),
            move_event(1000.0, -3.0, 7.5),
            move_event(1500.0, 0.02, 0.98),
            move_event(1550.0, 0.98, 0.02),
            move_event(1600.0, 0.02, 0.02),
            move_event(1650.0, 0.98, 0.98),
            move_event(4000.0, 1.4, -0.4),
            move_event(8000.0, 0.5, 0.5),
        ];
        let cursor = CursorEvents {
            moves,
            clicks: vec![click_event(f64::NAN), click_event(1500.0)],
        };
        let segments = vec![auto_segment(0.5, 9.0, 2.0)];
        let mut timeline = timeline_for(&segments, &cursor, 10.0);
        timeline.precompute();

        for sample in &timeline.samples {
            assert!(
                sample.amount.is_finite()
                    && sample.center.x.is_finite()
                    && sample.center.y.is_finite()
                    && sample.activity.is_finite(),
                "non-finite sample: {sample:?}"
            );
        }
        let mut t = 0.0f32;
        while t <= 10.0 {
            let zoom = timeline.sample(t);
            assert!(
                zoom.bounds.top_left.x.is_finite() && zoom.bounds.bottom_right.y.is_finite(),
                "non-finite bounds at t={t}"
            );
            assert_viewport_in_bounds(&zoom, &format!("hostile input at t={t}"));
            t += 0.037;
        }
        let (max_value_jump, _) = max_step_discontinuities(&timeline);
        assert!(
            max_value_jump < 0.08,
            "teleporting input caused a visible jump: {max_value_jump}"
        );
    }

    #[test]
    fn empty_cursor_events_fall_back_to_centered_focus() {
        let cursor = CursorEvents::default();
        let segments = vec![auto_segment(0.5, 5.0, 2.0)];
        let mut timeline = timeline_for(&segments, &cursor, 6.0);
        timeline.precompute();

        // Well after the spring has settled (~1s), framing is centered.
        let settled = timeline.sample(4.5);
        let expected = SegmentBounds::from_amount_center(
            2.0,
            XY::new(
                SegmentBounds::calculate_follow_center(FALLBACK_FOCUS, 0.25).0,
                SegmentBounds::calculate_follow_center(FALLBACK_FOCUS, 0.25).1,
            ),
        );
        assert!((settled.bounds.top_left.x - expected.top_left.x).abs() < 1e-3);
        assert!((settled.bounds.bottom_right.y - expected.bottom_right.y).abs() < 1e-3);
        assert!((settled.t - 1.0).abs() < 1e-3);
    }

    #[test]
    fn steady_state_matches_manual_target_framing() {
        // Parity anchor with the retired easing implementation: a settled
        // manual zoom must land on exactly the same framing formula.
        let cursor = CursorEvents::default();
        let segments = vec![manual_segment(0.5, 6.0, 2.0, 0.3, 0.7)];
        let mut timeline = timeline_for(&segments, &cursor, 7.0);
        timeline.precompute();

        let settled = timeline.sample(5.5);
        let expected = SegmentBounds::from_amount_center(2.0, XY::new(0.3, 0.7));
        assert!((settled.bounds.top_left.x - expected.top_left.x).abs() < 1e-3);
        assert!((settled.bounds.top_left.y - expected.top_left.y).abs() < 1e-3);
        assert!((settled.bounds.bottom_right.x - expected.bottom_right.x).abs() < 1e-3);
        assert!((settled.bounds.bottom_right.y - expected.bottom_right.y).abs() < 1e-3);
    }

    #[test]
    fn manual_corner_zoom_launches_already_aimed() {
        // A manual zoom to the top-left corner must scale straight into the
        // corner from the first visible frame — not zoom about the stale
        // (centered) framing and pan over at high magnification. While the
        // amount is at identity the center is unobservable, so the timeline
        // pre-aims it; with a corner-flush target (0,0) the viewport's
        // top-left then stays pinned to the content's top-left for the whole
        // ramp.
        let cursor = CursorEvents::default();
        let segments = vec![manual_segment(1.0, 5.0, 2.862, 0.0, 0.0)];
        let mut timeline = timeline_for(&segments, &cursor, 6.0);
        timeline.precompute();

        for t in [1.05f32, 1.2, 1.5, 2.0, 3.0] {
            let z = timeline.sample(t);
            assert!(
                z.bounds.top_left.x.abs() < 5e-3 && z.bounds.top_left.y.abs() < 5e-3,
                "viewport must stay corner-anchored during the ramp at t={t}: {:?}",
                z.bounds
            );
        }

        // Guard against the assertion above passing trivially (identity
        // bounds also have top_left = 0): the zoom must actually engage and
        // settle on the full manual amount.
        let settled = timeline.sample(4.5);
        assert!(
            (settled.display_amount() - 2.862).abs() < 1e-2,
            "zoom failed to settle on the manual amount: {}",
            settled.display_amount()
        );

        // And the pre-aim must never cause a visible pop: the viewport stays
        // continuous across the segment start. Thresholds mirror the other
        // continuity tests — a 2.862x ramp legitimately sweeps ~0.054/step at
        // peak spring velocity, while a center pop at (say) amount 1.5 would
        // jump ~0.25 in one step.
        let (max_value_jump, max_slope_jump) = max_step_discontinuities(&timeline);
        assert!(
            max_value_jump < 0.1,
            "pre-aim introduced a step discontinuity: {max_value_jump}"
        );
        assert!(
            max_slope_jump < 4.0,
            "pre-aim introduced a velocity discontinuity: {max_slope_jump}/s"
        );
    }

    #[test]
    fn zoom_out_returns_to_identity_and_zero_activity() {
        let cursor = CursorEvents::default();
        let segments = vec![manual_segment(0.5, 2.0, 2.0, 0.5, 0.5)];
        let mut timeline = timeline_for(&segments, &cursor, 6.0);
        timeline.precompute();

        let rest = timeline.sample(5.5);
        assert!((rest.display_amount() - 1.0).abs() < 1e-4);
        assert!(rest.t < 1e-3);
        assert!((rest.bounds.top_left.x).abs() < 1e-4);
        assert!((rest.bounds.bottom_right.x - 1.0).abs() < 1e-4);
    }

    #[test]
    fn degenerate_segments_do_not_break_the_timeline() {
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.5, 0.5)],
            clicks: vec![],
        };
        let segments = vec![
            manual_segment(1.0, 1.0, 2.0, 0.5, 0.5), // zero duration
            manual_segment(3.0, 2.5, 2.0, 0.5, 0.5), // reversed
            auto_segment(100.0, 105.0, 2.0),         // beyond duration
        ];
        let mut timeline = timeline_for(&segments, &cursor, 5.0);
        timeline.precompute();

        let mut t = 0.0f32;
        while t <= 5.0 {
            let zoom = timeline.sample(t);
            assert_viewport_in_bounds(&zoom, &format!("degenerate t={t}"));
            // None of these segments can activate, so the timeline is identity.
            assert!(
                (zoom.display_amount() - 1.0).abs() < 1e-6,
                "degenerate segment activated at t={t}"
            );
            t += 0.05;
        }

        // Zero-duration timelines (screenshot paths) still sample safely.
        let mut zero = timeline_for(&[], &CursorEvents::default(), 0.0);
        zero.ensure_precomputed_until(1.0);
        let frame0 = zero.sample(0.0);
        assert!((frame0.display_amount() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn sampling_before_precompute_clamps_to_seed_instead_of_diverging() {
        // The old focus interpolator silently fell back to a *different*
        // interpolation when precompute had not run (the scrub-path bug).
        // The timeline instead clamps to what is cached — callers must ensure
        // first, but an unensured sample can never disagree with an ensured
        // one at t=0.
        let cursor = CursorEvents::default();
        let segments = vec![manual_segment(0.5, 2.0, 2.0, 0.5, 0.5)];
        let unensured = timeline_for(&segments, &cursor, 6.0);
        let frame0 = unensured.sample(0.0);
        assert!((frame0.display_amount() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn precompute_cost_is_bounded_for_long_projects() {
        use std::time::{Duration, Instant};

        // Synthetic 30-minute project: 10 auto zoom segments and 50k cursor
        // move events with a click every 3 seconds.
        let duration_secs = 1800.0;
        let moves: Vec<CursorMoveEvent> = (0..50_000)
            .map(|i| {
                let t_ms = i as f64 * (duration_secs * 1000.0 / 50_000.0);
                move_event(
                    t_ms,
                    ((i as f64 * 0.0011).sin() + 1.0) / 2.0,
                    ((i as f64 * 0.0007).cos() + 1.0) / 2.0,
                )
            })
            .collect();
        let clicks: Vec<CursorClickEvent> =
            (0..600).map(|i| click_event(i as f64 * 3_000.0)).collect();
        let cursor = CursorEvents { moves, clicks };
        let segments: Vec<ZoomSegment> = (0..10)
            .map(|i| auto_segment(i as f64 * 170.0 + 10.0, i as f64 * 170.0 + 40.0, 2.0))
            .collect();

        // Amortization: ensuring an early time must NOT precompute the whole
        // 30-minute timeline. 1s of content is ~127 samples at the 8ms step;
        // the full timeline would be ~225k.
        let construct_start = Instant::now();
        let mut lazy = timeline_for(&segments, &cursor, duration_secs);
        let construct_elapsed = construct_start.elapsed();
        let ensure_start = Instant::now();
        lazy.ensure_precomputed_until(1.0);
        let ensure_elapsed = ensure_start.elapsed();
        let lazy_samples = lazy.samples.len();
        println!(
            "construct: {construct_elapsed:?}, ensure(1s): {ensure_elapsed:?}, samples after early ensure: {lazy_samples}"
        );
        assert!(
            lazy_samples < 1_000,
            "early ensure_precomputed_until precomputed {lazy_samples} samples; amortization is broken"
        );

        // Full precompute of the 30-minute timeline.
        let mut timeline = timeline_for(&segments, &cursor, duration_secs);
        let precompute_start = Instant::now();
        timeline.precompute();
        let precompute_elapsed = precompute_start.elapsed();
        let total_samples = timeline.samples.len();
        println!("precompute({total_samples} samples): {precompute_elapsed:?}");

        // 10k hot-path samples spread across the whole duration.
        let sample_start = Instant::now();
        let mut checksum = 0.0f64;
        for i in 0..10_000u32 {
            let t = (i as f32 * 0.18) % duration_secs as f32;
            checksum += timeline.sample(t).display_amount();
        }
        let sample_elapsed = sample_start.elapsed();
        println!("10k samples: {sample_elapsed:?} (checksum {checksum})");

        // Generous debug-mode bounds; release is far faster.
        assert!(
            precompute_elapsed < Duration::from_millis(500),
            "full precompute took {precompute_elapsed:?} (>500ms) for a 30-minute project"
        );
        assert!(
            sample_elapsed < Duration::from_millis(50),
            "10k samples took {sample_elapsed:?} (>50ms)"
        );
    }

    fn benchmark_project(duration_secs: f64, zoom_count: usize) -> ProjectConfiguration {
        let spacing = duration_secs / zoom_count as f64;
        let zoom_segments = (0..zoom_count)
            .map(|i| {
                let start = i as f64 * spacing + spacing * 0.25;
                auto_segment(start, start + 4.0, 2.0)
            })
            .collect();
        let mut project = project_with_crop_styles(zoom_segments, Vec::new());
        if let Some(timeline) = project.timeline.as_mut() {
            timeline.segments.push(TimelineSegment {
                recording_clip: 0,
                timescale: 1.0,
                start: 0.0,
                end: duration_secs,
                name: None,
                speed_audio_mode: None,
                volume: None,
                hide_cursor: None,
                voice_eq: None,
            });
        }
        project
    }

    fn benchmark_cursor(duration_secs: f64) -> CursorEvents {
        let moves = (0..(duration_secs * 60.0) as usize)
            .map(|i| {
                move_event(
                    i as f64 * 1000.0 / 60.0,
                    ((i as f64 * 0.0011).sin() + 1.0) / 2.0,
                    ((i as f64 * 0.0007).cos() + 1.0) / 2.0,
                )
            })
            .collect();
        CursorEvents {
            moves,
            clicks: Vec::new(),
        }
    }

    const CAMERA_SCREEN: XY<u32> = XY::new(1920, 1080);
    const CAMERA_FRAME: Option<XY<u32>> = Some(XY::new(1280, 720));

    fn camera_project(zoom_segments: Vec<ZoomSegment>) -> ProjectConfiguration {
        let mut project = project_with_crop_styles(zoom_segments, Vec::new());
        project.screen_motion_version = cap_project::SCREEN_MOTION_VERSION;
        project
    }

    fn scene(start: f64, end: f64, mode: cap_project::SceneMode) -> cap_project::SceneSegment {
        cap_project::SceneSegment {
            start,
            end,
            mode,
            split_layout: None,
            transition_in: 0.3,
            transition_out: 0.3,
        }
    }

    fn resting_cursor(x: f64, y: f64) -> CursorEvents {
        CursorEvents {
            moves: vec![move_event(0.0, x, y), move_event(10_000.0, x, y)],
            clicks: Vec::new(),
        }
    }

    fn camera_target(
        project: &ProjectConfiguration,
        camera: Option<XY<u32>>,
        focus: (f64, f64),
        time: f64,
    ) -> XY<f32> {
        ZoomTransformTimeline::from_project_for_clip(
            project,
            &resting_cursor(focus.0, focus.1),
            10.0,
            CAMERA_SCREEN,
            camera,
            0,
        )
        .targets_at(time, XY::new(0.5, 0.5))
        .center
    }

    /// Where on screen (fraction of the content rect) a focus lands for a
    /// travel-space center at `amount`.
    fn on_screen(focus: f64, center: f32, amount: f64) -> f64 {
        focus * amount - f64::from(center) * (amount - 1.0)
    }

    #[test]
    fn free_strip_takes_the_largest_side_the_camera_leaves() {
        let area = [0.0, 0.0, 1920.0, 1080.0];
        let bubble = 300.0;
        let at = |x: f64, y: f64| [x, y, x + bubble, y + bubble];
        let cases = [
            (
                "bottom right",
                at(1570.0, 730.0),
                [0.0, 0.0, 1520.0, 1080.0],
            ),
            ("bottom left", at(50.0, 730.0), [400.0, 0.0, 1920.0, 1080.0]),
            ("top right", at(1570.0, 50.0), [0.0, 0.0, 1520.0, 1080.0]),
            ("top left", at(50.0, 50.0), [400.0, 0.0, 1920.0, 1080.0]),
            ("bottom centre", at(810.0, 730.0), [0.0, 0.0, 1920.0, 680.0]),
            ("top centre", at(810.0, 50.0), [0.0, 400.0, 1920.0, 1080.0]),
            ("left centre", at(50.0, 390.0), [400.0, 0.0, 1920.0, 1080.0]),
            (
                "right centre",
                at(1570.0, 390.0),
                [0.0, 0.0, 1520.0, 1080.0],
            ),
        ];
        for (name, camera, expected) in cases {
            assert_eq!(free_strip(area, camera, 50.0), Some(expected), "{name}");
        }

        assert_eq!(
            free_strip(area, [2000.0, 0.0, 2300.0, 300.0], 50.0),
            None,
            "a camera outside the area frees nothing"
        );
        assert_eq!(
            free_strip(area, [-100.0, -100.0, 2100.0, 1200.0], 0.0),
            None,
            "a camera covering the area frees nothing"
        );
    }

    #[test]
    fn default_camera_moves_a_centred_focus_into_the_free_strip() {
        let project = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
        let center = camera_target(&project, CAMERA_FRAME, (0.5, 0.5), 5.0);
        let plain = camera_target(&project, None, (0.5, 0.5), 5.0);
        assert_eq!(plain, follow_center((0.5, 0.5)));

        // The default bubble while zoomed: 30% x 0.7 of the 1080 px short axis
        // plus 50 px, inset 50 px from the bottom-right corner; the free strip
        // ends a further 50 px left of it.
        let bubble = 1080.0 * 0.3 * 0.7 + 50.0;
        let strip_end = 1920.0 - 50.0 - bubble - 50.0;
        let expected = strip_end / 2.0 / 1920.0;
        let landed = on_screen(0.5, center.x, 2.0);
        assert!(
            (landed - expected).abs() < 1e-4,
            "focus landed at {landed}, expected {expected}"
        );
        assert!((0.39..0.41).contains(&landed), "{landed}");
        assert_eq!(center.y, plain.y, "a side strip only moves x");
    }

    #[test]
    fn camera_clearance_keeps_the_view_clamp_near_edges() {
        let project = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
        let centred_shift = f64::from(
            camera_target(&project, CAMERA_FRAME, (0.5, 0.5), 5.0).x
                - camera_target(&project, None, (0.5, 0.5), 5.0).x,
        );
        assert!(centred_shift > 0.09, "{centred_shift}");

        let right = camera_target(&project, CAMERA_FRAME, (0.97, 0.5), 5.0);
        assert_eq!(right.x, 1.0, "the clamp keeps the right edge reachable");
        assert_eq!(right, camera_target(&project, None, (0.97, 0.5), 5.0));

        let left_shift = f64::from(
            camera_target(&project, CAMERA_FRAME, (0.03, 0.5), 5.0).x
                - camera_target(&project, None, (0.03, 0.5), 5.0).x,
        );
        assert!(
            (0.0..centred_shift / 4.0).contains(&left_shift),
            "focus already clear of the camera barely moves: {left_shift}"
        );
    }

    #[test]
    fn camera_clearance_is_off_without_an_overlaid_camera() {
        use cap_project::SceneMode;

        let zoom = vec![auto_segment(1.0, 9.0, 2.0)];
        let plain = camera_target(&camera_project(zoom.clone()), None, (0.5, 0.5), 5.0);
        let assert_plain = |name: &str, project: &ProjectConfiguration, camera| {
            assert_eq!(
                camera_target(project, camera, (0.5, 0.5), 5.0),
                plain,
                "{name}"
            );
        };

        assert_plain("no camera", &camera_project(zoom.clone()), None);

        let mut hidden = camera_project(zoom.clone());
        hidden.camera.hide = true;
        assert_plain("hidden", &hidden, CAMERA_FRAME);

        let mut saved = camera_project(zoom.clone());
        saved.screen_motion_version = 0;
        assert_eq!(
            camera_target(&saved, CAMERA_FRAME, (0.5, 0.5), 5.0),
            camera_target(&saved, None, (0.5, 0.5), 5.0),
            "saved projects"
        );

        for mode in [
            SceneMode::CameraOnly,
            SceneMode::HideCamera,
            SceneMode::SplitScreen,
            SceneMode::Floating,
        ] {
            let mut project = camera_project(zoom.clone());
            project.timeline.as_mut().unwrap().scene_segments = vec![scene(0.0, 10.0, mode)];
            assert_plain(&format!("{mode:?} scene"), &project, CAMERA_FRAME);
        }

        let mut takeover = camera_project(zoom.clone());
        takeover.timeline.as_mut().unwrap().text_segments.push(
            serde_json::from_value(serde_json::json!({
                "start": 0.0, "end": 10.0, "layout": "splitLeft"
            }))
            .unwrap(),
        );
        assert_plain("text takeover", &takeover, CAMERA_FRAME);

        let mut styled = camera_project(zoom.clone());
        styled
            .timeline
            .as_mut()
            .unwrap()
            .style_segments
            .push(StyleSegment {
                start: 4.0,
                end: 6.0,
                overrides: StyleOverrides {
                    camera: Some(cap_project::Camera {
                        hide: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            });
        assert_plain("style hides the camera", &styled, CAMERA_FRAME);
        assert_ne!(
            camera_target(&styled, CAMERA_FRAME, (0.5, 0.5), 2.0),
            plain,
            "outside the style the camera is back"
        );

        let manual = camera_project(vec![manual_segment(1.0, 9.0, 2.0, 0.5, 0.5)]);
        assert_eq!(
            camera_target(&manual, CAMERA_FRAME, (0.5, 0.5), 5.0),
            XY::new(0.5, 0.5),
            "manual zoom keeps its position"
        );
    }

    #[test]
    fn camera_clearance_follows_the_camera_layout() {
        use cap_project::{CameraXPosition, CameraYPosition};

        let plain = camera_target(
            &camera_project(vec![auto_segment(1.0, 9.0, 2.0)]),
            None,
            (0.5, 0.5),
            5.0,
        );
        let centre = on_screen(0.5, plain.x, 2.0);
        let landed = |x: CameraXPosition, y: CameraYPosition| {
            let mut project = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
            project.camera.position = cap_project::CameraPosition { x, y };
            camera_target(&project, CAMERA_FRAME, (0.5, 0.5), 5.0)
        };
        let center = landed(CameraXPosition::Left, CameraYPosition::Bottom);
        assert!(on_screen(0.5, center.x, 2.0) > centre + 0.05 && center.y == plain.y);
        let center = landed(CameraXPosition::Right, CameraYPosition::Top);
        assert!(on_screen(0.5, center.x, 2.0) < centre - 0.05 && center.y == plain.y);
        let center = landed(CameraXPosition::Center, CameraYPosition::Bottom);
        assert!(on_screen(0.5, center.y, 2.0) < centre - 0.05 && center.x == plain.x);
        let center = landed(CameraXPosition::Center, CameraYPosition::Top);
        assert!(on_screen(0.5, center.y, 2.0) > centre + 0.05 && center.x == plain.x);

        let mut manual = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
        manual.camera.manual_position = Some(XY::new(0.1, 0.5));
        let center = camera_target(&manual, CAMERA_FRAME, (0.5, 0.5), 5.0);
        assert!(on_screen(0.5, center.x, 2.0) > centre + 0.05);
    }

    #[test]
    fn camera_appearing_mid_zoom_retargets_smoothly() {
        let mut project = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
        project.timeline.as_mut().unwrap().scene_segments =
            vec![scene(4.0, 6.0, cap_project::SceneMode::HideCamera)];
        let mut timeline = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &resting_cursor(0.5, 0.5),
            10.0,
            CAMERA_SCREEN,
            CAMERA_FRAME,
            0,
        );
        timeline.precompute();
        let shown = timeline.sample(3.5).bounds;
        let hidden = timeline.sample(5.5).bounds;
        assert!(
            shown.top_left.x < hidden.top_left.x - 0.05,
            "the view moves back to centre while the camera is hidden"
        );

        let mut plain = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &resting_cursor(0.5, 0.5),
            10.0,
            CAMERA_SCREEN,
            None,
            0,
        );
        plain.precompute();
        let (jump, slope) = max_step_discontinuities(&timeline);
        let (plain_jump, plain_slope) = max_step_discontinuities(&plain);
        assert!(
            jump <= plain_jump * 1.25 && slope <= plain_slope * 1.25,
            "largest step {jump} / {slope} vs {plain_jump} / {plain_slope} without a camera"
        );
    }

    #[test]
    fn camera_layout_edits_invalidate_zoom_samples() {
        let project = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
        let mut moved = project.clone();
        moved.camera.position.x = cap_project::CameraXPosition::Left;
        assert!(!ZoomTransformTimeline::project_inputs_match(
            &project,
            &moved,
            CAMERA_SCREEN,
            CAMERA_FRAME
        ));
        assert!(ZoomTransformTimeline::project_inputs_match(
            &project,
            &moved,
            CAMERA_SCREEN,
            None
        ));
        let mut mirrored = project.clone();
        mirrored.camera.mirror = true;
        assert!(ZoomTransformTimeline::project_inputs_match(
            &project,
            &mirrored,
            CAMERA_SCREEN,
            CAMERA_FRAME
        ));
    }

    #[test]
    fn saved_projects_sample_identically_with_a_camera() {
        let mut project = camera_project(vec![auto_segment(1.0, 9.0, 2.0)]);
        project.screen_motion_version = 0;
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.2, 0.8),
                move_event(3000.0, 0.7, 0.4),
                move_event(6000.0, 0.9, 0.9),
            ],
            clicks: vec![click_event(2000.0)],
        };
        let build = |camera| {
            let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                &project,
                &cursor,
                10.0,
                CAMERA_SCREEN,
                camera,
                0,
            );
            timeline.precompute();
            samples_hash(&timeline)
        };
        assert_eq!(build(CAMERA_FRAME), build(None));
    }

    /// `default_speed_fixture_hashes` on the timeline before zoom speeds,
    /// recorded on Linux x86_64: the spring and fixture use platform `libm`,
    /// so exact sample bits differ between targets. Default output on every
    /// OS is compared against the base build by export frame checksums.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const FROZEN_DEFAULT_SPEED_HASHES: [u64; 6] = [
        9_367_272_121_506_955_226,
        10_106_120_239_486_868_466,
        9_318_353_290_706_520_432,
        10_238_940_875_634_686_796,
        14_459_853_183_869_699_693,
        12_916_809_725_753_332_077,
    ];

    fn samples_hash(timeline: &ZoomTransformTimeline) -> u64 {
        timeline
            .samples
            .iter()
            .fold(0xcbf2_9ce4_8422_2325, |hash, sample| {
                [
                    sample.amount.to_bits(),
                    sample.center.x.to_bits(),
                    sample.center.y.to_bits(),
                    sample.activity.to_bits(),
                    u32::from(sample.snapped),
                ]
                .into_iter()
                .fold(hash, |hash, word| {
                    (hash ^ u64::from(word)).wrapping_mul(0x0100_0000_01b3)
                })
            })
    }

    #[test]
    #[ignore = "benchmark; run with --release --ignored --nocapture"]
    fn benchmark_zoom_timeline_rebuild() {
        use std::time::{Duration, Instant};

        const RUNS: usize = 15;
        let screen_size = XY::new(1920, 1080);
        let percentile = |times: &mut Vec<Duration>, p: f64| {
            times.sort_unstable();
            let index = ((times.len() - 1) as f64 * p).round() as usize;
            times[index].as_secs_f64() * 1000.0
        };

        println!(
            "| recording | auto zooms | playhead | build p50 | precompute p50 | rebuild p50 | rebuild p95 | samples hash |"
        );
        println!("| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |");
        for (minutes, zoom_count) in [(10.0, 20), (30.0, 60), (60.0, 120)] {
            let duration_secs = minutes * 60.0;
            let project = benchmark_project(duration_secs, zoom_count);
            let cursor = benchmark_cursor(duration_secs);
            for playhead_fraction in [0.5, 1.0] {
                let playhead = (duration_secs * playhead_fraction) as f32;
                let mut build_times = Vec::with_capacity(RUNS);
                let mut precompute_times = Vec::with_capacity(RUNS);
                let mut rebuild_times = Vec::with_capacity(RUNS);
                let mut checksum = 0.0f64;
                let mut hash = 0;
                for _ in 0..RUNS {
                    let build_start = Instant::now();
                    let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                        &project,
                        &cursor,
                        duration_secs,
                        screen_size,
                        None,
                        0,
                    );
                    let build_elapsed = build_start.elapsed();
                    let precompute_start = Instant::now();
                    timeline.ensure_precomputed_until(playhead);
                    let precompute_elapsed = precompute_start.elapsed();
                    checksum += timeline.sample(playhead).display_amount();
                    hash = samples_hash(&timeline);
                    build_times.push(build_elapsed);
                    precompute_times.push(precompute_elapsed);
                    rebuild_times.push(build_elapsed + precompute_elapsed);
                }
                std::hint::black_box(checksum);
                println!(
                    "| {minutes} min | {zoom_count} | {:.0}% | {:.3} ms | {:.3} ms | {:.3} ms | {:.3} ms | {hash:016x} |",
                    playhead_fraction * 100.0,
                    percentile(&mut build_times, 0.5),
                    percentile(&mut precompute_times, 0.5),
                    percentile(&mut rebuild_times, 0.5),
                    percentile(&mut rebuild_times, 0.95),
                );
            }
        }
    }

    #[test]
    fn auto_zoom_ignores_cursor_moves_in_timeline_cuts() {
        for (first, second, timescale) in [(0.0, 10.0, 1.0), (10.0, 0.0, 2.0)] {
            let mut project =
                project_with_crop_styles(vec![auto_segment(0.5, 7.9 / timescale, 2.0)], Vec::new());
            project.timeline.as_mut().unwrap().segments = [first, second]
                .into_iter()
                .map(|start| TimelineSegment {
                    start,
                    end: start + 4.0,
                    timescale,
                    ..Default::default()
                })
                .collect();
            let retained = vec![move_event(0.0, 0.2, 0.2), move_event(10000.0, 0.8, 0.8)];
            let mut polluted = retained.clone();
            polluted.extend([move_event(4000.0, 0.9, 0.9), move_event(7000.0, 0.1, 0.1)]);
            for sorted in [false, true] {
                let build = |mut moves: Vec<CursorMoveEvent>| {
                    if sorted {
                        moves.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
                    }
                    let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                        &project,
                        &CursorEvents {
                            moves,
                            clicks: Vec::new(),
                        },
                        8.0 / timescale,
                        XY::new(1920, 1080),
                        None,
                        0,
                    );
                    timeline.precompute();
                    timeline
                };
                let expected = build(retained.clone());
                assert_samples_identical(&expected, &build(polluted.clone()));
                for (time, position) in [(2.0 / timescale, first), (6.0 / timescale, second)] {
                    let focus = if position == 0.0 { 0.2 } else { 0.8 };
                    assert_eq!(
                        expected.targets_at(time, XY::new(0.5, 0.5)).center,
                        follow_center((focus, focus))
                    );
                }
            }
        }
    }

    fn cut_zoom_timeline(
        zoom: ZoomSegment,
        kept: &[(f64, f64)],
        moves: Vec<CursorMoveEvent>,
    ) -> ZoomTransformTimeline {
        let mut project = project_with_crop_styles(vec![zoom], Vec::new());
        project.timeline.as_mut().unwrap().segments = kept
            .iter()
            .map(|&(start, end)| TimelineSegment {
                start,
                end,
                timescale: 1.0,
                ..Default::default()
            })
            .collect();
        let mut timeline = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &CursorEvents {
                moves,
                clicks: Vec::new(),
            },
            8.0,
            XY::new(1920, 1080),
            None,
            0,
        );
        timeline.precompute();
        timeline
    }

    #[test]
    fn auto_zoom_across_cut_keeps_cursor_carried_into_each_range() {
        let timeline = cut_zoom_timeline(
            auto_segment(0.5, 7.9, 2.0),
            &[(10.0, 14.0), (20.0, 24.0)],
            vec![move_event(9000.0, 0.2, 0.2), move_event(19000.0, 0.8, 0.8)],
        );
        for (time, focus) in [(2.0, 0.2), (6.0, 0.8)] {
            assert_eq!(
                timeline.targets_at(time, XY::new(0.5, 0.5)).center,
                follow_center((focus, focus))
            );
        }
    }

    #[test]
    fn auto_zoom_ending_at_cut_ignores_cut_cursor_moves() {
        let build = |moves| {
            cut_zoom_timeline(
                auto_segment(0.5, 4.0, 2.0),
                &[(0.0, 4.0), (10.0, 14.0)],
                moves,
            )
        };
        let kept = vec![move_event(1000.0, 0.2, 0.2), move_event(11000.0, 0.8, 0.8)];
        let mut with_cut_moves = kept.clone();
        with_cut_moves.push(move_event(7000.0, 0.9, 0.9));
        let expected = build(kept);
        assert_samples_identical(&expected, &build(with_cut_moves));
        assert_eq!(
            expected.targets_at(2.0, XY::new(0.5, 0.5)).center,
            follow_center((0.2, 0.2))
        );
    }

    #[test]
    fn auto_zoom_across_cut_ignores_moves_at_the_cut_instant() {
        let build = |moves| {
            cut_zoom_timeline(
                auto_segment(0.5, 7.9, 2.0),
                &[(0.0, 4.0), (10.0, 14.0)],
                moves,
            )
        };
        let kept = vec![move_event(1000.0, 0.4, 0.4), move_event(10000.0, 0.8, 0.8)];
        let mut with_cut_move = kept.clone();
        with_cut_move.push(move_event(4000.0, 0.6, 0.4));
        assert_samples_identical(&build(kept), &build(with_cut_move));
    }

    #[test]
    fn auto_zoom_ending_at_a_split_keeps_its_end_move() {
        let moves = vec![
            move_event(1000.0, 0.4, 0.4),
            move_event(11000.0, 0.4, 0.4),
            move_event(14000.0, 0.6, 0.4),
        ];
        let build = |kept: &[(f64, f64)]| {
            cut_zoom_timeline(auto_segment(0.5, 8.0, 2.0), kept, moves.clone())
        };
        assert_samples_identical(
            &build(&[(0.0, 4.0), (10.0, 18.0)]),
            &build(&[(0.0, 4.0), (10.0, 14.0), (14.0, 18.0)]),
        );
    }

    #[test]
    fn auto_zoom_without_internal_cuts_matches_original_clusters() {
        let cursor = CursorEvents {
            moves: vec![
                move_event(0.0, 0.1, 0.1),
                move_event(2000.0, 0.3, 0.2),
                move_event(4000.0, 0.4, 0.3),
                move_event(6000.0, 0.9, 0.9),
                move_event(10000.0, 0.2, 0.2),
            ],
            clicks: Vec::new(),
        };
        for split in [None, Some(3.0), Some(3.754321)] {
            for (timescale, held) in [(1.0, false), (1.5, false), (1.5, true)] {
                let mut project = project_with_crop_styles(
                    vec![auto_segment(0.5, 6.0 / timescale, 2.0)],
                    vec![crop_style(
                        1.0,
                        3.0,
                        0,
                        Some(Crop {
                            position: XY::new(100, 100),
                            size: XY::new(1000, 800),
                        }),
                    )],
                );
                let config = project.timeline.as_mut().unwrap();
                config.segments = vec![TimelineSegment {
                    start: 0.0,
                    end: split.unwrap_or(8.0),
                    timescale,
                    ..Default::default()
                }];
                if let Some(split) = split {
                    config.segments.push(TimelineSegment {
                        start: split,
                        end: 8.0,
                        timescale,
                        ..Default::default()
                    });
                }
                config.segments.push(TimelineSegment {
                    start: 12.0,
                    end: 16.0,
                    timescale: 1.0,
                    ..Default::default()
                });
                if held {
                    config.text_segments.push(
                        serde_json::from_value(serde_json::json!({
                            "start": 2.0, "end": 3.0, "layout": "fullscreen"
                        }))
                        .unwrap(),
                    );
                }
                let build = || {
                    ZoomTransformTimeline::from_project_for_clip(
                        &project,
                        &cursor,
                        12.0,
                        XY::new(1920, 1080),
                        None,
                        0,
                    )
                };
                let mut actual = build();
                let mut original = build();
                let segment = &original.zoom_segments[0];
                let start = map_timeline_to_recording_secs(
                    &original.time_map,
                    segment.start,
                    Some(0),
                    false,
                );
                let end =
                    map_timeline_to_recording_secs(&original.time_map, segment.end, Some(0), false)
                        .max(start);
                original.clusters[0] = Some(ZoomClusters::new(
                    &cursor,
                    true,
                    start,
                    end,
                    segment,
                    &CursorCropMaps::from_project(&project, XY::new(1920, 1080)),
                    FollowRule::BoxMiddle,
                ));
                actual.precompute();
                original.precompute();
                assert_samples_identical(&actual, &original);
            }
        }
    }

    #[test]
    fn timeline_mapping_filters_clusters_in_recording_time() {
        // Timeline: single segment showing recording range [10s, 20s] at 1x,
        // so timeline t=1s corresponds to recording t=11s. A click at
        // recording 11s must aim the zoom; a click at recording 1s must not.
        let timeline_config = TimelineConfiguration {
            segments: vec![TimelineSegment {
                recording_clip: 0,
                timescale: 1.0,
                start: 10.0,
                end: 20.0,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            }],
            transitions: vec![],
            zoom_segments: vec![],
            scene_segments: vec![],
            style_segments: vec![],
            image_segments: vec![],
            shape_segments: Vec::new(),
            mask_segments: vec![],
            text_segments: vec![],
            caption_segments: vec![],
            keyboard_segments: vec![],
            audio_segments: vec![],
            camera3d_segments: Vec::new(),
        };
        let cursor = CursorEvents {
            moves: vec![
                move_event(1_000.0, 0.05, 0.05), // recording 1s: outside edit
                move_event(11_000.0, 0.9, 0.9),  // recording 11s: inside edit
            ],
            clicks: vec![click_event(1_000.0), click_event(11_000.0)],
        };
        let segments = vec![auto_segment(0.5, 8.0, 2.0)];
        let mut timeline = ZoomTransformTimeline::new(
            &segments,
            Some(&timeline_config),
            &cursor,
            ScreenMovementSpring::default(),
            10.0,
            None,
        );
        timeline.precompute();

        // Settled framing aims at the in-edit click (0.9, 0.9), not (0.05, 0.05).
        let settled = timeline.sample(6.0);
        let toward_bottom_right = SegmentBounds::from_amount_center(
            2.0,
            XY::new(
                SegmentBounds::calculate_follow_center((0.9, 0.9), 0.25).0,
                SegmentBounds::calculate_follow_center((0.9, 0.9), 0.25).1,
            ),
        );
        assert!(
            (settled.bounds.top_left.x - toward_bottom_right.top_left.x).abs() < 1e-2,
            "expected framing near {:?}, got {:?}",
            toward_bottom_right,
            settled.bounds
        );
    }

    #[test]
    fn timeline_mapping_uses_incoming_source_during_transition() {
        let timeline = TimelineConfiguration {
            segments: vec![
                TimelineSegment {
                    recording_clip: 0,
                    timescale: 1.0,
                    start: 0.0,
                    end: 4.0,
                    name: None,
                    speed_audio_mode: None,
                    hide_cursor: None,
                    voice_eq: None,
                    volume: None,
                },
                TimelineSegment {
                    recording_clip: 0,
                    timescale: 1.0,
                    start: 10.0,
                    end: 14.0,
                    name: None,
                    speed_audio_mode: None,
                    hide_cursor: None,
                    voice_eq: None,
                    volume: None,
                },
            ],
            transitions: vec![ClipTransition {
                segment_index: 1,
                kind: ClipTransitionType::CrossFade,
                duration: 0.5,
            }],
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            camera3d_segments: Vec::new(),
        };
        let map = build_time_map(Some(&timeline));

        assert_eq!(
            map_timeline_to_recording_secs(&map, 3.25, None, false),
            3.25
        );
        assert_eq!(
            map_timeline_to_recording_secs(&map, 3.75, None, false),
            10.25
        );
        assert_eq!(
            map_timeline_to_recording_secs(&map, 3.75, Some(0), false),
            10.25
        );
        assert_eq!(
            map_timeline_to_recording_secs(&map, 3.75, Some(0), true),
            3.75
        );
    }

    #[test]
    fn crop_map_identity_cases() {
        let screen = XY::new(1000u32, 1000u32);
        // Full-screen crop is the identity: no map.
        let full = Crop {
            position: XY::new(0, 0),
            size: XY::new(1000, 1000),
        };
        assert!(CursorCropMap::from_crop(&full, screen).is_none());
        // Degenerate inputs never produce a map.
        let degenerate = Crop {
            position: XY::new(0, 0),
            size: XY::new(0, 500),
        };
        assert!(CursorCropMap::from_crop(&degenerate, screen).is_none());
        assert!(CursorCropMap::from_crop(&full, XY::new(0, 0)).is_none());
    }

    #[test]
    fn crop_remaps_auto_zoom_focus_into_content_space() {
        // Screen 1000x1000 cropped to the bottom half: content = y 500..1000.
        let crop = Crop {
            position: XY::new(0, 500),
            size: XY::new(1000, 500),
        };
        let map = CursorCropMap::from_crop(&crop, XY::new(1000, 1000)).unwrap();

        // Cursor parked at raw (0.5, 0.75) = the exact CENTER of the visible
        // content. Uncropped this raw y would edge-snap to a bottom-flush
        // framing; content-space it must settle centered.
        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.5, 0.75), move_event(8_000.0, 0.5, 0.75)],
            clicks: vec![],
        };
        let segments = vec![auto_segment(0.5, 8.0, 2.0)];
        let mut with_crop = ZoomTransformTimeline::new(
            &segments,
            None,
            &cursor,
            ScreenMovementSpring::default(),
            10.0,
            Some(map),
        );
        with_crop.precompute();

        let settled = with_crop.sample(6.0);
        let centered = SegmentBounds::from_amount_center(2.0, XY::new(0.5, 0.5));
        assert!(
            (settled.bounds.top_left.y - centered.top_left.y).abs() < 1e-2,
            "expected centered framing {:?}, got {:?}",
            centered,
            settled.bounds
        );

        let mut without_crop = timeline_for(&segments, &cursor, 10.0);
        without_crop.precompute();
        let raw_settled = without_crop.sample(6.0);
        assert!(
            (raw_settled.bounds.top_left.y - centered.top_left.y).abs() > 0.2,
            "control: uncropped framing should NOT be centered, got {:?}",
            raw_settled.bounds
        );
    }

    #[test]
    fn cursor_in_cropped_away_region_aims_at_content_edge() {
        // Bottom-half crop; the cursor hovers in the removed TOP strip
        // (raw y = 0.05 -> content y < 0). The framing must clamp to a
        // top-flush viewport, not wander or blow up.
        let crop = Crop {
            position: XY::new(0, 500),
            size: XY::new(1000, 500),
        };
        let map = CursorCropMap::from_crop(&crop, XY::new(1000, 1000)).unwrap();

        let cursor = CursorEvents {
            moves: vec![move_event(0.0, 0.5, 0.05), move_event(8_000.0, 0.5, 0.05)],
            clicks: vec![],
        };
        let segments = vec![auto_segment(0.5, 8.0, 2.0)];
        let mut timeline = ZoomTransformTimeline::new(
            &segments,
            None,
            &cursor,
            ScreenMovementSpring::default(),
            10.0,
            Some(map),
        );
        timeline.precompute();

        let settled = timeline.sample(6.0);
        let top_flush = SegmentBounds::from_amount_center(2.0, XY::new(0.5, 0.0));
        assert!(
            (settled.bounds.top_left.y - top_flush.top_left.y).abs() < 1e-2,
            "expected top-flush framing {:?}, got {:?}",
            top_flush,
            settled.bounds
        );
    }

    #[test]
    fn segment_index_matches_linear_segment_scan() {
        let mut instant = manual_segment(4.0, 4.5, 2.0, 0.5, 0.5);
        instant.instant_animation = true;
        let mut instant_nan = manual_segment(f64::NAN, 9.0, 2.0, 0.5, 0.5);
        instant_nan.instant_animation = true;
        let cases = [
            vec![],
            vec![manual_segment(1.0, 2.0, 2.0, 0.5, 0.5)],
            vec![
                manual_segment(1.0, 6.0, 2.0, 0.5, 0.5),
                manual_segment(2.0, 3.0, 3.0, 0.5, 0.5),
                manual_segment(2.0, 3.0, 4.0, 0.5, 0.5),
                manual_segment(3.0, 3.0, 2.0, 0.5, 0.5),
                manual_segment(5.0, 4.0, 2.0, 0.5, 0.5),
                instant,
            ],
            vec![
                manual_segment(f64::NAN, 2.0, 2.0, 0.5, 0.5),
                manual_segment(-f64::NAN, 2.0, 2.0, 0.5, 0.5),
                manual_segment(1.0, f64::NAN, 2.0, 0.5, 0.5),
                manual_segment(-0.0, 0.0, 2.0, 0.5, 0.5),
                manual_segment(f64::NEG_INFINITY, 0.5, 2.0, 0.5, 0.5),
                manual_segment(7.0, f64::INFINITY, 2.0, 0.5, 0.5),
                instant_nan,
            ],
        ];
        for segments in cases {
            let timeline = timeline_for(&segments, &CursorEvents::default(), 10.0);
            let mut times: Vec<f64> = segments
                .iter()
                .flat_map(|s| [s.start, s.end, s.start - 0.1, s.end + 0.1])
                .flat_map(|t| [t, t.next_down(), t.next_up()])
                .collect();
            times.extend((0..=1300).map(|step| step as f64 * STEP_MS / 1000.0));
            for t in times {
                let linear_active = timeline
                    .zoom_segments
                    .iter()
                    .position(|s| t > s.start && t <= s.end);
                let linear_snap = timeline.zoom_segments.iter().any(|s| {
                    s.instant_animation
                        && t >= s.start - INSTANT_SNAP_WINDOW_SECS
                        && t <= s.end + INSTANT_SNAP_WINDOW_SECS
                });
                assert_eq!(timeline.segment_index.active_at(t), linear_active, "t={t}");
                assert_eq!(timeline.segment_index.snaps_at(t), linear_snap, "t={t}");
            }
        }
    }

    #[test]
    fn ordered_cluster_search_matches_full_scan() {
        let moves = vec![
            move_event(f64::NEG_INFINITY, 0.1, 0.1),
            move_event(0.0, 0.2, 0.2),
            move_event(500.0, f64::NAN, 0.5),
            move_event(500.0, 0.9, 0.9),
            move_event(500.0, 0.1, 0.9),
            move_event(1_000.0, 0.5, f64::INFINITY),
            move_event(2_000.0, 0.95, 0.05),
            move_event(2_000.0, 0.05, 0.95),
            move_event(3_500.0, 0.6, 0.4),
            move_event(9_000.0, 0.3, 0.7),
            move_event(f64::INFINITY, 0.8, 0.2),
        ];
        let cursor = CursorEvents {
            moves,
            clicks: vec![],
        };
        assert!(cursor.moves.is_sorted_by(|a, b| a.time_ms <= b.time_ms));
        let crop = CursorCropMap::from_crop(
            &Crop {
                position: XY::new(100, 50),
                size: XY::new(1600, 900),
            },
            XY::new(1920, 1080),
        );
        let bounds = [
            (0.0, 0.0),
            (0.0, 0.5),
            (0.5, 0.5),
            (0.5, 2.0),
            (0.6, 0.9),
            (2.5, 3.0),
            (4.0, 8.0),
            (10.0, 20.0),
            (-5.0, -1.0),
            (f64::NAN, 2.0),
            (0.5, f64::NAN),
            (f64::NEG_INFINITY, f64::INFINITY),
        ];
        for (start, end) in bounds {
            for (amount, crop, rule) in [1.0, 2.0, 4.0].into_iter().flat_map(|amount| {
                [None, crop].into_iter().flat_map(move |crop| {
                    [FollowRule::BoxMiddle, FollowRule::TimeWeighted]
                        .map(|rule| (amount, crop, rule))
                })
            }) {
                {
                    let ordered = build_clusters(&cursor, true, start, end, amount, crop, rule);
                    let scanned = build_clusters(&cursor, false, start, end, amount, crop, rule);
                    assert_eq!(
                        format!("{ordered:?}"),
                        format!("{scanned:?}"),
                        "range {start}..{end} amount {amount}"
                    );
                }
            }
        }
    }

    fn linear_cluster_center_at_time(
        clusters: &[ClickCluster],
        time_ms: f64,
    ) -> Option<(f64, f64)> {
        clusters
            .iter()
            .rev()
            .find(|cluster| cluster.start_time_ms <= time_ms)
            .or_else(|| clusters.first())
            .map(ClickCluster::center)
    }

    #[test]
    fn cluster_centers_match_linear_lookup_for_all_short_sequences() {
        let starts = [
            f64::NEG_INFINITY,
            -0.0,
            0.0,
            1.0,
            2.0,
            f64::INFINITY,
            f64::NAN,
        ];
        let queries = [
            f64::NEG_INFINITY,
            -1.0,
            -0.0,
            0.0,
            1.0_f64.next_down(),
            1.0,
            1.0_f64.next_up(),
            2.0,
            3.0,
            f64::INFINITY,
            f64::NAN,
        ];
        for length in 0..=4 {
            for mut sequence in 0..starts.len().pow(length) {
                let clusters = (0..length)
                    .map(|index| {
                        let start = starts[sequence % starts.len()];
                        sequence /= starts.len();
                        ClickCluster::new(f64::from(index), f64::from(index) * 0.5, start)
                    })
                    .collect();
                let centers = ClusterCenters::new(clusters);
                for time in queries {
                    assert_eq!(
                        centers.center_at(time),
                        linear_cluster_center_at_time(&centers.clusters, time),
                        "clusters {:?}, time {time}",
                        centers.clusters
                    );
                }
            }
        }
    }

    fn speed_segment(start: f64, end: f64, amount: f64, speed: f64) -> ZoomSegment {
        ZoomSegment {
            in_speed: speed,
            out_speed: speed,
            ..manual_segment(start, end, amount, 0.5, 0.5)
        }
    }

    fn into_speed(segment: ZoomSegment, spring: ScreenMovementSpring) -> f32 {
        segment_transitions(&[segment], spring, 0.0).0[0].into
    }

    #[test]
    fn only_a_playable_fast_zoom_can_pace_earlier_zooms_even_after_a_trim() {
        let spring = ScreenMovementSpring::NEW_PROJECT;
        let mut segments = [
            manual_segment(0.1, 1.2, 1.75, 0.45, 0.44),
            manual_segment(1.3, 2.5, 1.4, 0.62, 0.51),
            ZoomSegment {
                in_speed: 2.0,
                ..auto_segment(9.8, 9.8, 2.1)
            },
        ];
        let removed = precomputed(&segments[..2], spring, 18.6);
        assert_samples_identical(&removed, &precomputed(&segments, spring, 18.6));

        segments[2].end = 11.0;
        let trimmed = precomputed(&segments, spring, 3.2);
        let full = precomputed(&segments, spring, 20.0);
        let differs = |timeline: &ZoomTransformTimeline| {
            first_difference(&trimmed, &timeline.samples[..trimmed.samples.len()])
        };
        assert_eq!(differs(&full), None);
        assert!(differs(&removed).is_some());
    }

    #[test]
    fn an_empty_fast_zoom_has_no_early_start() {
        let timeline = precomputed(
            &[speed_segment(9.8, 9.8, 2.1, 2.0)],
            early(ScreenMovementSpring::NEW_PROJECT),
            18.6,
        );
        assert_eq!(timeline.sample(9.79).display_amount(), 1.0);
    }

    #[test]
    fn an_empty_slow_zoom_cannot_slow_a_touching_zoom_out() {
        let segments = [
            speed_segment(1.0, 3.0, 2.0, 2.0),
            speed_segment(3.0, 3.0, 1.5, 0.5),
        ];
        let spring = ScreenMovementSpring::NEW_PROJECT;
        for spring in [spring, early(spring)] {
            assert_samples_identical(
                &precomputed(&segments[..1], spring, 5.0),
                &precomputed(&segments, spring, 5.0),
            );
        }
    }

    #[test]
    fn empty_one_sided_cuts_do_not_break_a_join() {
        let segments = [
            speed_segment(1.0, 3.0, 2.0, 2.0),
            ZoomSegment {
                instant_in: true,
                ..auto_segment(3.1, 3.1, 2.0)
            },
            manual_segment(3.2, 5.0, 1.5, 0.7, 0.6),
        ];
        let spring = ScreenMovementSpring::NEW_PROJECT;
        let kept = [segments[0].clone(), segments[2].clone()];
        for spring in [spring, early(spring)] {
            assert_samples_identical(
                &precomputed(&kept, spring, 6.0),
                &precomputed(&segments, spring, 6.0),
            );
        }
    }

    /// Segments, cursor and springs covering auto (both follow rules), manual,
    /// instant, back-to-back and early zooms.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn default_speed_fixture_hashes() -> Vec<u64> {
        let mut instant = manual_segment(9.0, 10.5, 2.2, 0.8, 0.2);
        instant.instant_animation = true;
        let segments = vec![
            auto_segment(0.5, 3.0, 2.0),
            manual_segment(3.0, 4.2, 1.6, 0.3, 0.7),
            auto_segment(6.0, 6.3, 2.5),
            instant,
            auto_segment(10.5, 14.0, 1.8),
        ];
        let cursor = benchmark_cursor(16.0);
        let mut hashes = Vec::new();
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
            early(ScreenMovementSpring::NEW_PROJECT),
        ] {
            for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
                let timeline = timeline_with_rule(&segments, &cursor, spring, 16.0, rule);
                hashes.push(samples_hash(&timeline));
            }
        }
        hashes
    }

    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn default_speed_samples_match_the_motion_before_speeds_existed() {
        // Captured from the timeline before zoom speeds existed; a default
        // segment must still produce these samples bit for bit.
        assert_eq!(default_speed_fixture_hashes(), FROZEN_DEFAULT_SPEED_HASHES);
    }

    #[test]
    fn transition_speed_scales_zoom_in_and_out_time() {
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            let landing = spring_landing_secs(spring);
            let time_to = |speed: f64, from: f64, toward_out: bool| {
                let timeline = precomputed(&[speed_segment(1.0, 4.0, 2.0, speed)], spring, 7.0);
                let first = timeline.samples.iter().enumerate().position(|(i, s)| {
                    let t = i as f64 * STEP_MS / 1000.0;
                    t >= from
                        && if toward_out {
                            s.amount <= 1.1
                        } else {
                            s.amount >= 1.9
                        }
                });
                first.unwrap() as f64 * STEP_MS / 1000.0 - from
            };
            let step = STEP_MS / 1000.0;
            for (speed, factor) in [(0.5, 2.0), (2.0, 0.5), (4.0, 0.25), (0.25, 4.0)] {
                for out in [false, true] {
                    let from = if out { 4.0 } else { 1.0 };
                    let normal = time_to(1.0, from, out);
                    let scaled = time_to(speed, from, out);
                    assert!(
                        (scaled - normal * factor).abs() <= 2.0 * step * factor.max(1.0),
                        "speed {speed} out={out}: {scaled} vs normal {normal}"
                    );
                }
            }
            let normal = time_to(1.0, 1.0, false);
            assert!(
                (normal - landing).abs() <= 2.0 * step,
                "landing {landing} vs {normal}"
            );
        }
    }

    #[test]
    fn transition_speed_never_overshoots_or_drops_below_identity() {
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            for speed in [0.25, 0.5, 1.0, 2.0, 4.0] {
                let timeline = precomputed(&[speed_segment(1.0, 4.0, 2.0, speed)], spring, 14.0);
                let (_, peak) = rise(&timeline, 1.0, 2.0, 0.9);
                assert!(peak <= 2.0 + 1e-3, "speed {speed}: peak {peak}");
                assert!(timeline.samples.iter().all(|s| s.amount >= 1.0));
                let last = timeline.samples.last().unwrap();
                assert_eq!(last.amount, 1.0, "speed {speed} never settled");
                assert_eq!(last.activity, 0.0);
            }
        }
    }

    #[test]
    fn out_of_range_speeds_clamp_and_non_finite_reads_normal() {
        let spring = ScreenMovementSpring::NEW_PROJECT;
        let samples = |speed: f64| {
            samples_hash(&precomputed(
                &[speed_segment(1.0, 4.0, 2.0, speed)],
                spring,
                6.0,
            ))
        };
        assert_eq!(samples(f64::NAN), samples(1.0));
        assert_eq!(samples(f64::INFINITY), samples(1.0));
        assert_eq!(samples(100.0), samples(ZoomSegment::TRANSITION_SPEED_MAX));
        assert_eq!(samples(0.0), samples(ZoomSegment::TRANSITION_SPEED_MIN));
        assert_eq!(samples(-3.0), samples(ZoomSegment::TRANSITION_SPEED_MIN));
    }

    /// A slow segment long enough for its transition stays slow, a shorter
    /// one runs just fast enough to land and never faster than normal, and a
    /// fast one is left alone however short.
    #[test]
    fn slow_segments_too_short_for_their_transition_speed_up_to_land() {
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            let landing = spring_landing_secs(spring);
            let slow = ZoomSegment::TRANSITION_SPEED_SLOW;
            let long = speed_segment(1.0, 1.0 + landing / slow * 1.5, 2.0, slow);
            assert_eq!(into_speed(long, spring), slow as f32);
            let length = landing / slow * 0.6;
            let short = speed_segment(1.0, 1.0 + length, 2.0, slow);
            let speed = f64::from(into_speed(short.clone(), spring));
            assert!(speed > slow && speed <= 1.0, "{speed}");
            assert!((speed - landing / length).abs() < 1e-6);
            let timeline = precomputed(&[short], spring, 4.0);
            let at_end = amount_at(&timeline, 1.0 + length);
            assert!(at_end >= 1.85, "short slow zoom reached {at_end}");
            let (_, peak) = rise(&timeline, 1.0, 2.0, 0.5);
            assert!(peak <= 2.0 + 1e-3, "peak {peak}");
            let tiny = speed_segment(1.0, 1.0 + landing * 0.5, 2.0, slow);
            assert_eq!(into_speed(tiny, spring), 1.0);
            let fast = speed_segment(1.0, 1.05, 2.0, ZoomSegment::TRANSITION_SPEED_FAST);
            assert_eq!(into_speed(fast, spring), 2.0);
        }
    }

    #[test]
    fn an_early_start_is_room_for_a_short_slow_zoom_to_land() {
        let slow = ZoomSegment::TRANSITION_SPEED_SLOW;
        let lead = ScreenMovementSpring::EARLY_START_SECS;
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            let landing = spring_landing_secs(spring);
            let short = speed_segment(3.0, 3.2, 2.0, slow);
            let into = |segments: &[ZoomSegment], lead_in_secs: f64| {
                f64::from(
                    segment_transitions(segments, spring, lead_in_secs)
                        .0
                        .last()
                        .unwrap()
                        .into,
                )
            };
            assert_eq!(into(&[short.clone()], 0.0), 1.0);
            assert_eq!(into(&[short.clone()], lead), slow);

            let before = |end: f64| speed_segment(1.0, end, 2.0, 1.0);
            assert_eq!(into(&[before(3.0), short.clone()], lead), 1.0);
            let some_room = into(&[before(2.9), short.clone()], lead);
            let expected = (landing / 0.3).min(1.0);
            assert!(
                (some_room - expected).abs() < 1e-6 && some_room > slow,
                "{some_room} with 0.1 s free before, expected {expected}"
            );

            let mut released_cut = before(2.6);
            released_cut.instant_animation = true;
            let after_cut = into(&[released_cut.clone(), short.clone()], lead);
            let expected = (landing / 0.5).min(1.0);
            assert!(
                (after_cut - expected).abs() < 1e-6,
                "{after_cut} after a cut zoom's snap window, expected {expected}"
            );
            let timeline = precomputed(&[released_cut, short.clone()], early(spring), 6.0);
            let at_end = amount_at(&timeline, 3.2);
            assert!(at_end >= 1.85, "after a cut zoom it only reached {at_end}");

            let timeline = precomputed(&[short], early(spring), 6.0);
            let at_end = amount_at(&timeline, 3.2);
            assert!(at_end >= 1.9, "short early slow zoom reached {at_end}");
            let moving_at = timeline
                .samples
                .iter()
                .position(|sample| sample.amount > 1.0)
                .unwrap() as f64
                * STEP_MS
                / 1000.0;
            assert!(
                (moving_at - (3.0 - lead / slow)).abs() <= 2.0 * STEP_MS / 1000.0,
                "started moving at {moving_at}"
            );
        }
    }

    #[test]
    fn mixed_speed_back_to_back_segments_stay_continuous_and_bounded() {
        let spring = ScreenMovementSpring::NEW_PROJECT;
        let normal = precomputed(
            &[
                speed_segment(1.0, 2.0, 2.0, 1.0),
                speed_segment(2.0, 3.5, 3.0, 1.0),
            ],
            spring,
            6.0,
        );
        let (normal_jump, normal_slope) = max_step_discontinuities(&normal);
        for (first, second) in [(2.0, 0.5), (0.5, 2.0), (4.0, 0.25), (0.25, 4.0)] {
            for (a, b) in [(2.0, 3.0), (3.0, 1.5)] {
                let timeline = precomputed(
                    &[
                        speed_segment(1.0, 2.0, a, first),
                        speed_segment(2.0, 3.5, b, second),
                    ],
                    spring,
                    6.0,
                );
                let top = a.max(b) as f32;
                for sample in &timeline.samples {
                    assert!(sample.amount >= 1.0 && sample.amount <= top + 1e-3);
                }
                let (jump, slope) = max_step_discontinuities(&timeline);
                assert!(
                    jump <= normal_jump * 4.5 && slope <= normal_slope * 16.5,
                    "speeds {first}/{second} amounts {a}/{b}: jump {jump} slope {slope} vs {normal_jump} {normal_slope}"
                );
            }
        }
    }

    #[test]
    fn a_slower_segment_taking_over_mid_zoom_never_passes_its_amount() {
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            let peak = |hand_over: f64, first: f64, second: f64| {
                precomputed(
                    &[
                        speed_segment(1.0, hand_over, 2.0, first),
                        speed_segment(hand_over, 4.0, 2.0, second),
                    ],
                    spring,
                    6.0,
                )
                .samples
                .iter()
                .map(|sample| sample.amount)
                .fold(f32::MIN, f32::max)
            };
            for hand_over in [1.05, 1.1, 1.2] {
                // The spring's own overshoot at one speed is the most a
                // hand-over between speeds may show.
                let single_speed = peak(hand_over, 1.0, 1.0);
                for (first, second) in [(2.0, 0.5), (4.0, 0.25), (2.0, 1.0), (1.0, 0.5)] {
                    let mixed = peak(hand_over, first, second);
                    assert!(
                        mixed <= single_speed + 1e-3,
                        "speeds {first}/{second} handing over at {hand_over}: peak {mixed} vs {single_speed}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_faster_segment_taking_over_mid_zoom_moves_on_without_a_kink() {
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            let timeline = precomputed(
                &[
                    speed_segment(1.0, 1.2, 2.0, 1.0),
                    speed_segment(1.2, 4.0, 2.0, 2.0),
                ],
                spring,
                6.0,
            );
            let hand_over = (1.2 * 1000.0 / STEP_MS) as usize;
            let moved: Vec<f32> = (hand_over - 3..hand_over + 4)
                .map(|step| timeline.samples[step + 1].amount - timeline.samples[step].amount)
                .collect();
            for pair in moved.windows(2) {
                assert!(
                    pair[1] <= pair[0] * 1.3,
                    "the zoom lurched across the hand-over: {moved:?}"
                );
            }
        }
    }

    #[test]
    fn early_zooms_land_as_the_segment_opens_at_every_speed() {
        for spring in [
            early(ScreenMovementSpring::default()),
            early(ScreenMovementSpring::NEW_PROJECT),
        ] {
            let at_start = |speed: f64| {
                amount_at(
                    &precomputed(&[speed_segment(2.0, 5.0, 2.0, speed)], spring, 6.0),
                    2.0,
                )
            };
            let normal = at_start(1.0);
            for speed in [0.5, 2.0] {
                let scaled = at_start(speed);
                assert!(
                    (scaled - normal).abs() < 0.02,
                    "speed {speed}: {scaled} as the segment opens vs {normal}"
                );
            }
        }
    }

    #[test]
    fn a_zoom_out_caught_by_a_segment_at_another_speed_stays_bounded() {
        let largest_step = |timeline: &ZoomTransformTimeline| {
            timeline
                .samples
                .windows(2)
                .map(|pair| (pair[1].amount - pair[0].amount).abs())
                .fold(0.0f32, f32::max)
        };
        for spring in [
            ScreenMovementSpring::default(),
            ScreenMovementSpring::NEW_PROJECT,
        ] {
            for (first, second) in [(2.0, 0.5), (0.5, 2.0)] {
                for (a, b) in [(2.0, 1.5), (1.5, 2.0)] {
                    let timeline = precomputed(
                        &[
                            speed_segment(1.0, 3.0, a, first),
                            speed_segment(3.1, 6.0, b, second),
                        ],
                        spring,
                        8.0,
                    );
                    let top = f64::max(a, b);
                    for sample in &timeline.samples {
                        assert!(
                            sample.amount >= 1.0 && sample.amount <= top as f32 + 1e-3,
                            "speeds {first}/{second} amounts {a}/{b}: {}",
                            sample.amount
                        );
                    }
                    // The furthest the faster spring moves in one step alone.
                    let alone = largest_step(&precomputed(
                        &[speed_segment(1.0, 3.0, top, f64::max(first, second))],
                        spring,
                        8.0,
                    ));
                    let step = largest_step(&timeline);
                    assert!(
                        step <= alone * 1.05,
                        "speeds {first}/{second} amounts {a}/{b}: step {step} vs {alone}"
                    );
                }
            }

            let mut instant = speed_segment(3.1, 4.0, 1.5, 0.5);
            instant.instant_animation = true;
            let timeline = precomputed(
                &[
                    speed_segment(1.0, 3.0, 2.0, 2.0),
                    instant,
                    speed_segment(4.3, 6.0, 2.0, 1.0),
                ],
                spring,
                8.0,
            );
            for sample in &timeline.samples {
                assert!(
                    sample.amount >= 1.0 && sample.amount <= 2.0 + 1e-3,
                    "slow instant between eased zooms: {}",
                    sample.amount
                );
            }
        }
    }

    #[test]
    fn zoom_out_keeps_the_speed_of_the_segment_it_leaves() {
        let spring = ScreenMovementSpring::NEW_PROJECT;
        // A slow segment followed by a gap then a fast one: the zoom-out of the
        // slow segment stays slow.
        let mixed = precomputed(
            &[
                speed_segment(1.0, 3.0, 2.0, 0.5),
                speed_segment(5.0, 6.0, 2.0, 2.0),
            ],
            spring,
            8.0,
        );
        let slow_only = precomputed(&[speed_segment(1.0, 3.0, 2.0, 0.5)], spring, 8.0);
        for secs in [3.1, 3.4, 4.0, 4.9] {
            assert_eq!(amount_at(&mixed, secs), amount_at(&slow_only, secs));
        }
    }

    #[test]
    fn speed_changes_only_the_zoom_not_cursor_following() {
        let cursor = benchmark_cursor(10.0);
        let build = |speed: f64| {
            let segment = ZoomSegment {
                in_speed: speed,
                out_speed: speed,
                ..auto_segment(1.0, 8.0, 2.0)
            };
            timeline_with_rule(
                &[segment],
                &cursor,
                ScreenMovementSpring::NEW_PROJECT,
                10.0,
                FollowRule::TimeWeighted,
            )
        };
        let normal = build(1.0);
        for speed in [0.5, 2.0] {
            let timeline = build(speed);
            // Once the zoom has landed the framing follows the cursor the same
            // way at every speed.
            for secs in [3.0, 5.0, 7.5] {
                let index = (secs * 1000.0 / STEP_MS) as usize;
                let (a, b) = (timeline.samples[index], normal.samples[index]);
                assert!((a.amount - b.amount).abs() < 1e-3);
                assert!(
                    (a.center.x - b.center.x).abs() < 2e-3
                        && (a.center.y - b.center.y).abs() < 2e-3,
                    "speed {speed} at {secs}: {:?} vs {:?}",
                    a.center,
                    b.center
                );
            }
        }
    }

    #[test]
    fn instant_segments_ignore_speed_and_zoom_speed_ignores_glide() {
        let cursor = CursorEvents::default();
        let mut instant = manual_segment(1.0, 2.0, 2.5, 0.5, 0.5);
        instant.instant_animation = true;
        let mut base = timeline_for(&[instant.clone()], &cursor, 4.0);
        base.precompute();
        for speed in [0.5, 2.0] {
            let segment = ZoomSegment {
                in_speed: speed,
                out_speed: speed,
                ..instant.clone()
            };
            let mut timeline = timeline_for(&[segment], &cursor, 4.0);
            timeline.precompute();
            assert_samples_identical(&base, &timeline);
        }

        let spring = ScreenMovementSpring::default();
        let normal = precomputed(&[speed_segment(1.0, 3.0, 2.0, 1.0)], spring, 5.0);
        let glide = ZoomSegment {
            glide_speed: 3.0,
            glide_direction: GlideDirection::Left,
            ..speed_segment(1.0, 3.0, 2.0, 1.0)
        };
        assert_samples_identical(&normal, &precomputed(&[glide], spring, 5.0));
    }

    #[test]
    fn speeds_follow_timeline_time_across_clip_cuts() {
        // A slow zoom spanning a cut between two clips moves exactly as it does
        // on a single clip: transitions run in timeline time.
        let segments = vec![speed_segment(1.0, 6.0, 2.0, 0.5)];
        let single = project_with_crop_styles(segments.clone(), Vec::new());
        let mut cut = single.clone();
        cut.timeline.as_mut().unwrap().segments = [0.0, 10.0]
            .into_iter()
            .map(|start| TimelineSegment {
                start,
                end: start + 4.0,
                timescale: 1.0,
                ..Default::default()
            })
            .collect();
        let build = |project: &ProjectConfiguration| {
            let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                project,
                &CursorEvents::default(),
                8.0,
                XY::new(1920, 1080),
                None,
                0,
            );
            timeline.precompute();
            timeline
        };
        assert_samples_identical(&build(&single), &build(&cut));
    }

    struct TargetsBeforeZoomSpeeds {
        amount: f32,
        center: XY<f32>,
        activity: f32,
        segment_active: bool,
        snap: bool,
    }

    /// The target rule of the timeline before zoom speeds existed, written
    /// out again from that code. Never edit it to follow a change to the
    /// shipping rule: it is what the shipping rule is held to.
    fn targets_before_zoom_speeds(
        timeline: &ZoomTransformTimeline,
        timeline_secs: f64,
        held_center: XY<f32>,
        lead_in_secs: f64,
    ) -> TargetsBeforeZoomSpeeds {
        let snap = timeline.zoom_segments.iter().any(|segment| {
            segment.instant_animation
                && timeline_secs >= segment.start - INSTANT_SNAP_WINDOW_SECS
                && timeline_secs <= segment.end + INSTANT_SNAP_WINDOW_SECS
        });
        let active = match timeline.follow {
            FollowRule::BoxMiddle => timeline.segment_index.active_at(timeline_secs),
            FollowRule::TimeWeighted => timeline.segment_index.active_from(timeline_secs),
        };
        let active = active.or_else(|| {
            (lead_in_secs > 0.0 && !snap)
                .then(|| {
                    timeline
                        .segment_index
                        .starting_within(timeline_secs, lead_in_secs)
                })
                .flatten()
                .filter(|&index| !timeline.zoom_segments[index].instant_animation)
        });

        match active {
            Some(index) => {
                let segment = &timeline.zoom_segments[index];
                let timeline_secs = timeline_secs.max(segment.start);
                let amount = if segment.amount.is_finite() {
                    segment.amount.max(1.0)
                } else {
                    1.0
                };
                let center = match segment.mode {
                    ZoomMode::Manual { x, y } => {
                        (f64::from(x).clamp(0.0, 1.0), f64::from(y).clamp(0.0, 1.0))
                    }
                    ZoomMode::Auto => {
                        let recording_ms = map_timeline_to_recording_secs(
                            time_map_at(
                                &timeline.time_map,
                                timeline_secs,
                                timeline.time_map_ordered,
                            ),
                            timeline_secs,
                            timeline.recording_clip,
                            timeline.prefer_outgoing,
                        ) * 1000.0;
                        let focus = timeline.clusters[index]
                            .as_ref()
                            .and_then(|clusters| clusters.center_at(timeline_secs, recording_ms))
                            .unwrap_or(FALLBACK_FOCUS);
                        let focus = (focus.0.clamp(0.0, 1.0), focus.1.clamp(0.0, 1.0));
                        let center =
                            SegmentBounds::calculate_follow_center(focus, segment.edge_snap_ratio);
                        match &timeline.camera_clearance {
                            Some(clearance) if amount > 1.0 => {
                                clearance.clear_center(timeline_secs, focus, center, amount)
                            }
                            _ => center,
                        }
                    }
                };
                TargetsBeforeZoomSpeeds {
                    amount: amount as f32,
                    center: XY::new(center.0 as f32, center.1 as f32),
                    activity: 1.0,
                    segment_active: true,
                    snap,
                }
            }
            None => TargetsBeforeZoomSpeeds {
                amount: 1.0,
                center: held_center,
                activity: 0.0,
                segment_active: false,
                snap,
            },
        }
    }

    /// Every step of the timeline before zoom speeds existed, from the same
    /// inputs as `timeline` and with springs of its own. Like the rule above,
    /// never edited to follow the shipping code.
    fn samples_before_zoom_speeds(
        timeline: &ZoomTransformTimeline,
        spring: ScreenMovementSpring,
    ) -> Vec<TimelineSample> {
        let spring_config = SpringMassDamperSimulationConfig {
            tension: spring.stiffness,
            mass: spring.mass,
            friction: spring.damping,
        };
        let initial = targets_before_zoom_speeds(timeline, 0.0, XY::new(0.5, 0.5), 0.0);
        let mut center_sim = SpringMassDamperSimulation::new(spring_config);
        center_sim.set_position(initial.center);
        center_sim.set_velocity(XY::new(0.0, 0.0));
        center_sim.set_target_position(initial.center);
        let mut aux_sim = SpringMassDamperSimulation::new(spring_config);
        aux_sim.set_position(XY::new(initial.amount, initial.activity));
        aux_sim.set_velocity(XY::new(0.0, 0.0));
        aux_sim.set_target_position(XY::new(initial.amount, initial.activity));

        let mut samples = vec![TimelineSample {
            amount: initial.amount.max(1.0),
            center: XY::new(
                initial.center.x.clamp(0.0, 1.0),
                initial.center.y.clamp(0.0, 1.0),
            ),
            activity: initial.activity.clamp(0.0, 1.0),
            snapped: false,
        }];
        let mut held_center = initial.center;
        while samples.len() < timeline.total_samples {
            let step_secs = samples.len() as f64 * STEP_MS / 1000.0;
            let targets =
                targets_before_zoom_speeds(timeline, step_secs, held_center, timeline.lead_in_secs);
            if targets.segment_active {
                held_center = targets.center;
            }
            center_sim.set_target_position(targets.center);
            aux_sim.set_target_position(XY::new(targets.amount, targets.activity));
            if targets.snap {
                center_sim.set_position(targets.center);
                center_sim.set_velocity(XY::new(0.0, 0.0));
                aux_sim.set_position(XY::new(targets.amount, targets.activity));
                aux_sim.set_velocity(XY::new(0.0, 0.0));
            } else {
                if aux_sim.position.x <= CENTER_PREAIM_MAX_AMOUNT {
                    center_sim.set_position(targets.center);
                    center_sim.set_velocity(XY::new(0.0, 0.0));
                }
                center_sim.run(STEP_MS as f32);
                aux_sim.run(STEP_MS as f32);
            }
            if aux_sim.position.x < 1.0 {
                aux_sim.position.x = 1.0;
                aux_sim.velocity.x = 0.0;
            }
            samples.push(TimelineSample {
                amount: aux_sim.position.x,
                center: XY::new(
                    center_sim.position.x.clamp(0.0, 1.0),
                    center_sim.position.y.clamp(0.0, 1.0),
                ),
                activity: aux_sim.position.y.clamp(0.0, 1.0),
                snapped: targets.snap,
            });
        }
        samples
    }

    fn sample_bits(sample: &TimelineSample) -> [u32; 5] {
        [
            sample.amount.to_bits(),
            sample.center.x.to_bits(),
            sample.center.y.to_bits(),
            sample.activity.to_bits(),
            u32::from(sample.snapped),
        ]
    }

    fn first_difference(
        timeline: &ZoomTransformTimeline,
        expected: &[TimelineSample],
    ) -> Option<usize> {
        if timeline.samples.len() != expected.len() {
            return Some(timeline.samples.len().min(expected.len()));
        }
        timeline
            .samples
            .iter()
            .zip(expected)
            .position(|(got, want)| sample_bits(got) != sample_bits(want))
    }

    /// The frozen hashes above only build on Linux x86_64, because exact
    /// sample bits follow each platform's `libm`. This holds every OS to the
    /// same thing a different way: the shipping timeline against the old
    /// arithmetic run in the same process, bit for bit, for projects whose
    /// zooms have default speeds, released instant zooms among them.
    #[test]
    fn default_speed_samples_are_the_arithmetic_from_before_zoom_speeds() {
        let cursor = benchmark_cursor(16.0);
        let mut compared = 0;
        for with_instant in [false, true] {
            let mut fourth = manual_segment(9.0, 10.5, 2.2, 0.8, 0.2);
            fourth.instant_animation = with_instant;
            let mut sixth = auto_segment(14.3, 15.2, 3.0);
            sixth.instant_animation = with_instant;
            let segments = vec![
                auto_segment(0.5, 3.0, 2.0),
                manual_segment(3.0, 4.2, 1.6, 0.3, 0.7),
                auto_segment(6.0, 6.3, 2.5),
                fourth,
                auto_segment(10.5, 14.0, 1.8),
                sixth,
            ];
            for spring in [
                ScreenMovementSpring::default(),
                ScreenMovementSpring::NEW_PROJECT,
                early(ScreenMovementSpring::default()),
                early(ScreenMovementSpring::NEW_PROJECT),
            ] {
                for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
                    let timeline = timeline_with_rule(&segments, &cursor, spring, 16.0, rule);
                    let expected = samples_before_zoom_speeds(&timeline, spring);
                    assert_eq!(
                        first_difference(&timeline, &expected),
                        None,
                        "instant {with_instant} {rule:?} early {}",
                        spring.start_zooms_early
                    );
                    compared += expected.len();
                }
            }
        }
        assert!(compared >= 16 * 2_000, "only {compared} steps compared");

        let mut project = camera_project(vec![
            auto_segment(1.0, 4.0, 2.0),
            manual_segment(5.0, 7.0, 1.8, 0.9, 0.1),
        ]);
        project.screen_movement_spring = early(ScreenMovementSpring::NEW_PROJECT);
        let mut timeline = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &resting_cursor(0.5, 0.5),
            9.0,
            CAMERA_SCREEN,
            CAMERA_FRAME,
            0,
        );
        timeline.precompute();
        assert!(timeline.camera_clearance.is_some());
        let expected = samples_before_zoom_speeds(&timeline, project.screen_movement_spring);
        assert_eq!(
            first_difference(&timeline, &expected),
            None,
            "with a camera"
        );
    }

    /// The comparison above is only worth something while it can tell the
    /// two apart: each speed and each one-sided cut moves the samples away
    /// from the old arithmetic, and each default-valued spelling does not.
    #[test]
    fn only_a_speed_or_a_one_sided_cut_leaves_the_old_arithmetic() {
        let spring = early(ScreenMovementSpring::NEW_PROJECT);
        let differs = |change: &dyn Fn(&mut ZoomSegment)| {
            let mut second = manual_segment(3.5, 5.0, 1.6, 0.3, 0.7);
            change(&mut second);
            let timeline = precomputed(
                &[manual_segment(1.0, 3.0, 2.0, 0.7, 0.4), second],
                spring,
                8.0,
            );
            first_difference(&timeline, &samples_before_zoom_speeds(&timeline, spring)).is_some()
        };
        assert!(!differs(&|_| {}));
        assert!(!differs(&|segment| {
            segment.in_speed = 1.0;
            segment.out_speed = 1.0;
        }));
        assert!(!differs(&|segment| segment.in_speed = f64::NAN));
        assert!(!differs(&|segment| segment.out_speed = f64::INFINITY));
        assert!(!differs(&|segment| segment.instant_animation = true));
        assert!(!differs(&|segment| {
            segment.instant_animation = true;
            segment.in_speed = 0.5;
            segment.out_speed = 2.0;
        }));
        assert!(!differs(&|segment| segment.in_speed = 1.00005));
        assert!(!differs(&|segment| segment.out_speed = 0.99995));
        assert!(differs(&|segment| segment.in_speed = 1.001));
        assert!(differs(&|segment| segment.in_speed = 0.5));
        assert!(differs(&|segment| segment.in_speed = 2.0));
        assert!(differs(&|segment| segment.out_speed = 0.5));
        assert!(differs(&|segment| segment.out_speed = 2.0));
        assert!(differs(&|segment| segment.instant_in = true));
        assert!(differs(&|segment| segment.instant_out = true));
    }

    /// A zoom that cuts on both sides plays as released versions play
    /// `instant_animation`, however the two sides were spelled.
    #[test]
    fn a_cut_on_both_sides_is_the_released_instant_zoom() {
        let cursor = benchmark_cursor(8.0);
        let build = |change: &dyn Fn(&mut ZoomSegment)| {
            let mut second = auto_segment(3.5, 5.0, 1.6);
            change(&mut second);
            timeline_with_rule(
                &[manual_segment(1.0, 3.0, 2.0, 0.7, 0.4), second],
                &cursor,
                early(ScreenMovementSpring::NEW_PROJECT),
                8.0,
                FollowRule::TimeWeighted,
            )
        };
        let released = build(&|segment| segment.instant_animation = true);
        assert_samples_identical(
            &released,
            &build(&|segment| {
                segment.instant_in = true;
                segment.instant_out = true;
            }),
        );
        assert_samples_identical(
            &released,
            &build(&|segment| {
                segment.set_cut(ZoomSide::In, true);
                segment.set_cut(ZoomSide::Out, true);
            }),
        );
    }

    /// The blend `sample` has always made between the two neighbouring steps,
    /// written out again so a change to it shows.
    fn blend_of_neighbouring_steps(
        timeline: &ZoomTransformTimeline,
        timeline_secs: f32,
    ) -> InterpolatedZoom {
        let last = timeline.samples.len() - 1;
        let pos = (f64::from(timeline_secs).max(0.0)) * 1000.0 / STEP_MS;
        let idx = (pos as usize).min(last);
        let next = (idx + 1).min(last);
        let frac = (pos - idx as f64).clamp(0.0, 1.0) as f32;
        let a = timeline.samples[idx];
        let b = timeline.samples[next];
        let amount = a.amount + (b.amount - a.amount) * frac;
        let center_x = a.center.x + (b.center.x - a.center.x) * frac;
        let center_y = a.center.y + (b.center.y - a.center.y) * frac;
        let activity = a.activity + (b.activity - a.activity) * frac;
        InterpolatedZoom {
            t: f64::from(activity).clamp(0.0, 1.0),
            bounds: SegmentBounds::from_amount_center(
                f64::from(amount),
                XY::new(f64::from(center_x), f64::from(center_y)),
            ),
        }
    }

    fn zoom_bits(zoom: &InterpolatedZoom) -> [u64; 5] {
        [
            zoom.t.to_bits(),
            zoom.bounds.top_left.x.to_bits(),
            zoom.bounds.top_left.y.to_bits(),
            zoom.bounds.bottom_right.x.to_bits(),
            zoom.bounds.bottom_right.y.to_bits(),
        ]
    }

    /// Frame times at every common export and playback rate, plus a fine
    /// sweep that lands between every pair of steps.
    fn frame_times(duration: f64) -> Vec<f32> {
        let mut times = Vec::new();
        for fps in [24.0, 25.0, 30.0, 50.0, 59.94, 60.0, 120.0, 1000.0] {
            let mut frame = 0.0;
            while frame / fps <= duration {
                times.push((frame / fps) as f32);
                frame += 1.0;
            }
        }
        times
    }

    #[test]
    fn every_frame_is_the_blend_of_its_two_neighbouring_steps() {
        let cursor = benchmark_cursor(16.0);
        for instant in [false, true] {
            let mut fourth = manual_segment(9.005, 10.503, 2.2, 0.8, 0.2);
            fourth.instant_animation = instant;
            let segments = vec![
                auto_segment(0.5, 3.0, 2.0),
                manual_segment(3.0, 4.2, 1.6, 0.3, 0.7),
                auto_segment(6.0, 6.3, 2.5),
                fourth,
                speed_segment(10.503, 12.0, 1.8, 0.5),
                speed_segment(13.0, 14.0, 2.0, 2.0),
            ];
            for spring in [
                ScreenMovementSpring::default(),
                early(ScreenMovementSpring::NEW_PROJECT),
            ] {
                for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
                    let timeline = timeline_with_rule(&segments, &cursor, spring, 16.0, rule);
                    let last = timeline.samples.len() - 1;
                    let mut inside_instant_cuts = 0;
                    for t in frame_times(16.0) {
                        assert_eq!(
                            zoom_bits(&timeline.sample(t)),
                            zoom_bits(&blend_of_neighbouring_steps(&timeline, t)),
                            "instant {instant} {rule:?} at {t}"
                        );
                        let pos = f64::from(t).max(0.0) * 1000.0 / STEP_MS;
                        let idx = (pos as usize).min(last);
                        let (a, b) = (timeline.samples[idx], timeline.samples[(idx + 1).min(last)]);
                        if pos > idx as f64 && a.snapped && b.snapped && a.amount != b.amount {
                            inside_instant_cuts += 1;
                        }
                    }
                    assert!(
                        !instant || inside_instant_cuts > 0,
                        "{rule:?}: no frame falls between the two steps around an instant cut"
                    );
                }
            }
        }
    }

    struct TestRng(u64);

    impl TestRng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }

        fn range(&mut self, low: f64, high: f64) -> f64 {
            low + (high - low) * self.unit()
        }
    }

    fn random_cursor(seed: u64, span_secs: f64) -> CursorEvents {
        let mut rng = TestRng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).max(1));
        let count = 60 + (rng.next() % 80) as usize;
        let mut moves: Vec<CursorMoveEvent> = (0..count)
            .map(|index| {
                let t = index as f64 * span_secs * 1000.0 / count as f64;
                move_event(t, rng.unit(), rng.unit())
            })
            .collect();
        moves.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        CursorEvents {
            moves,
            clicks: (0..5)
                .map(|index| click_event(index as f64 * 900.0 + 123.0))
                .collect(),
        }
    }

    fn random_window_project(
        seed: u64,
    ) -> (
        ProjectConfiguration,
        Vec<CursorEvents>,
        f64,
        XY<u32>,
        Option<XY<u32>>,
    ) {
        let mut rng = TestRng(seed.wrapping_mul(0x2545_f491_4f6c_dd1d).max(1));
        let recording_clips = 2usize;
        let clips = 2 + (rng.next() % 4) as usize;
        let mut segments = Vec::with_capacity(clips);
        let mut max_source_end = 0.0f64;
        for _ in 0..clips {
            let recording_clip = (rng.next() % recording_clips as u64) as u32;
            let start = rng.range(0.0, 4.0);
            let length = rng.range(1.0, 4.0);
            let timescale = [0.5, 1.0, 1.5, 2.0][(rng.next() % 4) as usize];
            max_source_end = max_source_end.max(start + length);
            segments.push(TimelineSegment {
                recording_clip,
                timescale,
                start,
                end: start + length,
                ..Default::default()
            });
        }
        let duration = segments.iter().map(TimelineSegment::duration).sum::<f64>();
        let zoom_count = 5 + (rng.next() % 9) as usize;
        let mut zooms = Vec::with_capacity(zoom_count);
        for _ in 0..zoom_count {
            let start = rng.range(0.0, (duration - 0.1).max(0.1));
            let length = rng.range(0.05, (duration - start).max(0.05));
            let end = (start + length).min(duration);
            let amount = rng.range(1.1, 4.0);
            let mut segment = if rng.next() % 3 == 0 {
                manual_segment(start, end, amount, rng.unit(), rng.unit())
            } else {
                auto_segment(start, end, amount)
            };
            let instant = rng.next() % 6 == 0;
            let set_in = rng.next() % 7 == 0;
            let set_out = rng.next() % 9 == 0;
            let cut_in = rng.next() % 11 == 0;
            let cut_out = rng.next() % 13 == 0;
            if instant {
                segment.instant_animation = true;
            } else {
                if set_in {
                    let speed = [0.3, 0.5, 1.5, 2.5][rng.next() as usize % 4];
                    segment.set_transition_speed(ZoomSide::In, speed);
                    segment.separate_transition_speeds = true;
                }
                if set_out {
                    let speed = [0.4, 0.75, 2.0][rng.next() as usize % 3];
                    segment.set_transition_speed(ZoomSide::Out, speed);
                    segment.separate_transition_speeds = true;
                }
                if cut_in {
                    segment.set_cut(ZoomSide::In, true);
                }
                if cut_out {
                    segment.set_cut(ZoomSide::Out, true);
                }
            }
            zooms.push(segment);
        }
        let mut project = project_with_crop_styles(zooms, Vec::new());
        let timeline = project.timeline.as_mut().expect("timeline");
        timeline.segments = segments;
        if rng.next() % 3 == 0 {
            let crop = Some(Crop {
                position: XY::new(40, 60),
                size: XY::new(800, 600),
            });
            timeline
                .style_segments
                .push(crop_style(0.5, duration * 0.6, 0, crop));
        }
        if rng.next() % 4 == 0 {
            project.screen_motion_version = cap_project::SCREEN_MOTION_VERSION;
        }
        if rng.next() % 3 == 0 {
            project.screen_movement_spring = ScreenMovementSpring::NEW_PROJECT;
        }
        if rng.next() % 5 == 0 {
            project.screen_movement_spring = ScreenMovementSpring {
                stiffness: 80.0,
                damping: 22.0,
                mass: 2.0,
                start_zooms_early: true,
            };
        }
        let screen = XY::new(1920, 1080);
        let camera = (rng.next() % 2 == 0).then_some(XY::new(1280, 720));
        let cursors = (0..recording_clips)
            .map(|clip| random_cursor(seed * 17 + clip as u64 + 1, max_source_end + 1.0))
            .collect();
        (project, cursors, duration, screen, camera)
    }

    fn assert_zoom_matches(
        label: &str,
        actual: InterpolatedZoom,
        expected: InterpolatedZoom,
        tolerance: f64,
    ) {
        let close = |a: f64, b: f64| {
            if a.is_nan() && b.is_nan() {
                true
            } else {
                (a - b).abs() <= tolerance
            }
        };
        assert!(
            close(actual.t, expected.t),
            "{label}: t {} vs {}",
            actual.t,
            expected.t
        );
        for (name, a, b) in [
            ("tl.x", actual.bounds.top_left.x, expected.bounds.top_left.x),
            ("tl.y", actual.bounds.top_left.y, expected.bounds.top_left.y),
            (
                "br.x",
                actual.bounds.bottom_right.x,
                expected.bounds.bottom_right.x,
            ),
            (
                "br.y",
                actual.bounds.bottom_right.y,
                expected.bounds.bottom_right.y,
            ),
        ] {
            assert!(close(a, b), "{label}: {name} {a} vs {b}");
        }
    }

    #[test]
    fn windowed_timelines_match_full_simulation_over_random_projects_and_windows() {
        const FPS: u32 = 30;
        for seed in 1..=12u64 {
            let (project, cursors, duration, screen, camera) = random_window_project(seed);
            let total_frames = (duration * f64::from(FPS)).ceil() as u32;
            for clip in 0..cursors.len() {
                let plan = ZoomProjectPlan::for_project(&project, screen, camera);
                let paced = plan.paced;
                for outgoing in [false, true] {
                    let mut eager = if outgoing {
                        ZoomTransformTimeline::from_project_for_outgoing_clip(
                            &project,
                            &cursors[clip],
                            duration,
                            screen,
                            camera,
                            clip as u32,
                        )
                    } else {
                        ZoomTransformTimeline::from_project_for_clip(
                            &project,
                            &cursors[clip],
                            duration,
                            screen,
                            camera,
                            clip as u32,
                        )
                    };
                    eager.precompute();
                    let window_count = 3u32;
                    for chunk in 0..window_count {
                        let start_frame = total_frames * chunk / window_count;
                        let end_frame =
                            (total_frames * (chunk + 1) / window_count).max(start_frame + 1);
                        let from = ((start_frame as f64 / f64::from(FPS)) - 2.0 / f64::from(FPS))
                            .max(0.0) as f32;
                        let to = (end_frame as f32) / FPS as f32;
                        let window = ZoomTimelineWindow {
                            from_secs: from,
                            to_secs: to,
                        };
                        let mut windowed = if outgoing {
                            ZoomTransformTimeline::from_project_for_outgoing_clip_with_plan_in_window(
                                &plan,
                                &cursors[clip],
                                duration,
                                clip as u32,
                                window,
                            )
                        } else {
                            ZoomTransformTimeline::from_project_for_clip_with_plan_in_window(
                                &plan,
                                &cursors[clip],
                                duration,
                                clip as u32,
                                window,
                            )
                        };
                        for frame in start_frame..end_frame.min(total_frames) {
                            let ensure = (frame as f32 + 1.0) / FPS as f32;
                            windowed.ensure_precomputed_until(ensure);
                            let time = frame as f32 / FPS as f32;
                            let prev = if frame == 0 {
                                0.0
                            } else {
                                (frame - 1) as f32 / FPS as f32
                            };
                            let label = format!(
                                "seed {seed} clip {clip} outgoing {outgoing} frame {frame}"
                            );
                            assert_zoom_matches(
                                &label,
                                windowed.sample(time),
                                eager.sample(time),
                                if paced { 0.0 } else { 1e-6 },
                            );
                            assert_zoom_matches(
                                &format!("{label} prev"),
                                windowed.sample(prev),
                                eager.sample(prev),
                                if paced { 0.0 } else { 1e-6 },
                            );
                            assert_eq!(
                                windowed.snapped_within(prev, time),
                                eager.snapped_within(prev, time),
                                "{label} snapped"
                            );
                        }
                        for time in [from, (from + to) * 0.5, to, from.midpoint(to)] {
                            if time >= 0.0 && f64::from(time) <= duration {
                                assert_zoom_matches(
                                    &format!(
                                        "seek seed {seed} clip {clip} outgoing {outgoing} at {time}"
                                    ),
                                    windowed.sample(time),
                                    eager.sample(time),
                                    if paced { 0.0 } else { 1e-6 },
                                );
                            }
                        }
                        if !paced && start_frame > 0 {
                            assert!(
                                windowed.precomputed_sample_count()
                                    < eager.precomputed_sample_count(),
                                "seed {seed} clip {clip} chunk {chunk}: windowed {} vs eager {}",
                                windowed.precomputed_sample_count(),
                                eager.precomputed_sample_count()
                            );
                            assert!(
                                windowed.built_cluster_count() <= eager.built_cluster_count(),
                                "seed {seed} clip {clip} chunk {chunk}: clusters {} vs {}",
                                windowed.built_cluster_count(),
                                eager.built_cluster_count()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn export_windows_cover_only_frames_in_the_requested_chunks() {
        use crate::FrameWindows;
        let (project, cursors, duration, screen, camera) = random_window_project(7);
        let fps = 30u32;
        let total_frames = (duration * f64::from(fps)).ceil() as u32;
        let chunks = 4u32;
        let mut eager = ZoomTransformTimeline::from_project_for_clip(
            &project,
            &cursors[0],
            duration,
            screen,
            camera,
            0,
        );
        eager.precompute();
        let plan = ZoomProjectPlan::for_project(&project, screen, camera);
        for chunk in 0..chunks {
            let start = total_frames * chunk / chunks;
            let end = total_frames * (chunk + 1) / chunks;
            let windows = FrameWindows::new(vec![start..end]);
            let (incoming, _outgoing) =
                crate::zoom_timeline_windows(&project, fps, &windows, cursors.len());
            let Some(window) = incoming[0] else { continue };
            let mut timeline = ZoomTransformTimeline::from_project_for_clip_with_plan_in_window(
                &plan,
                &cursors[0],
                duration,
                0,
                window,
            );
            for frame in start..end {
                let time_f64 = frame as f64 / f64::from(fps);
                let Some((_, clip)) = crate::timeline_frame_range(&project, time_f64) else {
                    continue;
                };
                if clip != 0 {
                    continue;
                }
                timeline.ensure_precomputed_until((frame as f32 + 1.0) / fps as f32);
                let time = frame as f32 / fps as f32;
                assert_zoom_matches(
                    &format!("chunk {chunk} frame {frame}"),
                    timeline.sample(time),
                    eager.sample(time),
                    if plan.paced { 0.0 } else { 1e-6 },
                );
            }
        }
    }

    fn synthetic_clip_project(clips: usize) -> (ProjectConfiguration, Vec<CursorEvents>, f64) {
        let duration = 3600.0f64;
        let clip_len = duration / clips as f64;
        let mut segments = Vec::with_capacity(clips);
        let mut zooms = Vec::with_capacity(clips);
        let mut cursors = Vec::with_capacity(clips);
        for clip in 0..clips {
            let start = clip as f64 * clip_len;
            segments.push(TimelineSegment {
                recording_clip: clip as u32,
                timescale: 1.0,
                start: 0.0,
                end: clip_len,
                name: None,
                speed_audio_mode: None,
                volume: None,
                hide_cursor: None,
                voice_eq: None,
            });
            zooms.push(auto_segment(
                start + clip_len * 0.05,
                start + clip_len * 0.95,
                2.0,
            ));
            let moves = (0..(clip_len * 30.0) as usize)
                .map(|index| {
                    let t_ms = index as f64 * 1000.0 / 30.0;
                    move_event(
                        t_ms,
                        ((index as f64 * 0.07 + clip as f64 * 0.13).sin() + 1.0) / 2.0,
                        ((index as f64 * 0.05 + clip as f64 * 0.11).cos() + 1.0) / 2.0,
                    )
                })
                .collect();
            cursors.push(CursorEvents {
                moves,
                clicks: Vec::new(),
            });
        }
        let mut project = project_with_crop_styles(zooms, Vec::new());
        project.timeline.as_mut().expect("timeline").segments = segments;
        (project, cursors, duration)
    }

    #[test]
    fn export_windows_include_outgoing_transition_clips() {
        use crate::FrameWindows;
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    {"recordingClip": 0, "start": 0.0, "end": 4.0, "timescale": 1.0},
                    {"recordingClip": 1, "start": 0.0, "end": 4.0, "timescale": 1.0}
                ],
                "transitions": [
                    {"segmentIndex": 1, "type": "cross-fade", "duration": 0.6}
                ],
                "zoomSegments": [
                    {"start": 0.0, "end": 3.0, "amount": 2.0, "mode": "auto"},
                    {"start": 3.5, "end": 6.0, "amount": 1.8,
                     "mode": {"manual": {"x": 0.3, "y": 0.7}}}
                ]
            }
        }))
        .expect("project");
        let duration = project.timeline.as_ref().expect("timeline").duration();
        let fps = 30u32;
        let total_frames = (duration * f64::from(fps)).ceil() as u32;
        let screen = XY::new(1920, 1080);
        let cursors = vec![random_cursor(3, 10.0), random_cursor(4, 10.0)];
        let eager_incoming: Vec<_> = (0..2)
            .map(|clip| {
                let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                    &project,
                    &cursors[clip],
                    duration,
                    screen,
                    None,
                    clip as u32,
                );
                timeline.precompute();
                timeline
            })
            .collect();
        let eager_outgoing: Vec<_> = (0..2)
            .map(|clip| {
                let mut timeline = ZoomTransformTimeline::from_project_for_outgoing_clip(
                    &project,
                    &cursors[clip],
                    duration,
                    screen,
                    None,
                    clip as u32,
                );
                timeline.precompute();
                timeline
            })
            .collect();
        let plan = ZoomProjectPlan::for_project(&project, screen, None);
        let mut saw_transition = false;
        for chunk in 0..4u32 {
            let start = total_frames * chunk / 4;
            let end = total_frames * (chunk + 1) / 4;
            let windows = FrameWindows::new(vec![start..end]);
            let (incoming, outgoing) = crate::zoom_timeline_windows(&project, fps, &windows, 2);
            for clip in 0..2usize {
                if let Some(window) = incoming[clip] {
                    let mut timeline =
                        ZoomTransformTimeline::from_project_for_clip_with_plan_in_window(
                            &plan,
                            &cursors[clip],
                            duration,
                            clip as u32,
                            window,
                        );
                    for frame in start..end {
                        timeline.ensure_precomputed_until((frame as f32 + 1.0) / fps as f32);
                        let time = frame as f32 / fps as f32;
                        assert_zoom_matches(
                            &format!("incoming clip {clip} chunk {chunk} frame {frame}"),
                            timeline.sample(time),
                            eager_incoming[clip].sample(time),
                            if plan.paced { 0.0 } else { 1e-6 },
                        );
                    }
                }
                if let Some(window) = outgoing[clip] {
                    let mut timeline =
                        ZoomTransformTimeline::from_project_for_outgoing_clip_with_plan_in_window(
                            &plan,
                            &cursors[clip],
                            duration,
                            clip as u32,
                            window,
                        );
                    for frame in start..end {
                        let frame_time = f64::from(frame) / f64::from(fps);
                        let transition = project
                            .timeline
                            .as_ref()
                            .and_then(|timeline| timeline.get_frame_mapping(frame_time));
                        let is_outgoing = matches!(
                            transition,
                            Some(cap_project::TimelineFrameMapping::Transition {
                                outgoing: source,
                                ..
                            }) if source.segment.recording_clip == clip as u32
                        );
                        if !is_outgoing {
                            continue;
                        }
                        saw_transition = true;
                        timeline.ensure_precomputed_until((frame as f32 + 1.0) / fps as f32);
                        let time = frame as f32 / fps as f32;
                        let prev = (time - 1.0 / fps as f32).max(0.0);
                        assert_zoom_matches(
                            &format!("outgoing clip {clip} chunk {chunk} frame {frame}"),
                            timeline.sample(time),
                            eager_outgoing[clip].sample(time),
                            if plan.paced { 0.0 } else { 1e-6 },
                        );
                        assert_zoom_matches(
                            &format!("outgoing prev clip {clip} chunk {chunk} frame {frame}"),
                            timeline.sample(prev),
                            eager_outgoing[clip].sample(prev),
                            if plan.paced { 0.0 } else { 1e-6 },
                        );
                    }
                }
            }
        }
        assert!(saw_transition, "transition frames were not exercised");
    }

    #[test]
    #[ignore = "benchmark; run with --release --ignored --nocapture"]
    fn benchmark_zoom_timeline_clip_fanout() {
        use std::time::Instant;

        let screen = XY::new(1920, 1080);
        let fps = 30u32;
        println!(
            "| clips | path | chunk | timelines | clusters | simulated samples | chunk ms | max single-ensure ms |"
        );
        println!("| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
        for clips in [100usize, 1000] {
            let (project, cursors, duration) = synthetic_clip_project(clips);
            let clip_len = duration / clips as f64;
            let chunk_ranges: Vec<(usize, usize)> = (0..4)
                .map(|chunk| {
                    let start_clip = clips * chunk / 4;
                    let end_clip = clips * (chunk + 1) / 4;
                    (start_clip, end_clip)
                })
                .collect();
            for before in [true, false] {
                let mut total_clusters = 0usize;
                let mut total_samples = 0usize;
                let mut total_timelines = 0usize;
                let mut total_ms = 0.0;
                let mut chunk_summaries = Vec::new();
                for (chunk, (start_clip, end_clip)) in chunk_ranges.iter().enumerate() {
                    let start = Instant::now();
                    let plan = if before {
                        None
                    } else {
                        Some(ZoomProjectPlan::for_project(&project, screen, None))
                    };
                    let mut max_ensure_ms = 0.0f64;
                    let mut chunk_clusters = 0usize;
                    let mut chunk_samples = 0usize;
                    let mut chunk_timelines = 0usize;
                    if before {
                        for clip in 0..clips {
                            let t0 = Instant::now();
                            let mut timeline = ZoomTransformTimeline::from_project_for_clip(
                                &project,
                                &cursors[clip],
                                duration,
                                screen,
                                None,
                                clip as u32,
                            );
                            chunk_timelines += 1;
                            chunk_clusters += timeline.built_cluster_count();
                            if (*start_clip..*end_clip).contains(&clip) {
                                timeline.ensure_precomputed_until(
                                    (clip as f64 * clip_len + clip_len) as f32,
                                );
                                max_ensure_ms =
                                    max_ensure_ms.max(t0.elapsed().as_secs_f64() * 1000.0);
                                chunk_samples += timeline.precomputed_sample_count();
                            }
                        }
                    } else {
                        let plan = plan.as_ref().expect("plan");
                        let to = (*end_clip as f64 * clip_len) as f32;
                        for clip in *start_clip..*end_clip {
                            let t0 = Instant::now();
                            let clip_start = clip as f64 * clip_len;
                            let from = (clip_start - 2.0 / f64::from(fps)).max(0.0) as f32;
                            let clip_end = ((clip + 1) as f64 * clip_len) as f32;
                            let window = ZoomTimelineWindow {
                                from_secs: from,
                                to_secs: to.min(clip_end),
                            };
                            let mut timeline =
                                ZoomTransformTimeline::from_project_for_clip_with_plan_in_window(
                                    plan,
                                    &cursors[clip],
                                    duration,
                                    clip as u32,
                                    window,
                                );
                            chunk_timelines += 1;
                            chunk_clusters += timeline.built_cluster_count();
                            timeline
                                .ensure_precomputed_until(((clip + 1) as f64 * clip_len) as f32);
                            max_ensure_ms = max_ensure_ms.max(t0.elapsed().as_secs_f64() * 1000.0);
                            chunk_samples += timeline.precomputed_sample_count();
                        }
                    }
                    let chunk_ms = start.elapsed().as_secs_f64() * 1000.0;
                    total_ms += chunk_ms;
                    total_clusters += chunk_clusters;
                    total_samples += chunk_samples;
                    total_timelines += chunk_timelines;
                    chunk_summaries.push((
                        chunk,
                        chunk_timelines,
                        chunk_clusters,
                        chunk_samples,
                        chunk_ms,
                        max_ensure_ms,
                    ));
                }
                for (chunk, timelines, clusters, samples, chunk_ms, max_ms) in &chunk_summaries {
                    println!(
                        "| {clips} | {} | {chunk} | {timelines} | {clusters} | {samples} | {chunk_ms:.2} | {max_ms:.2} |",
                        if before { "before" } else { "after" }
                    );
                }
                println!(
                    "| {clips} | {} | all | {total_timelines} | {total_clusters} | {total_samples} | {total_ms:.2} | {} |",
                    if before { "before" } else { "after" },
                    {
                        let max = chunk_summaries.iter().map(|s| s.5).fold(0.0f64, f64::max);
                        format!("{max:.2}")
                    }
                );
                std::hint::black_box((total_timelines, total_clusters, total_samples));
            }
        }
    }
}
