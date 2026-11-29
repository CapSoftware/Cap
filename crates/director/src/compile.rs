use std::collections::HashSet;

use cap_project::{
    AspectRatio, AudioTrackSegment, BackgroundConfiguration, BackgroundSource, BorderConfiguration,
    Camera3DKeyframe, Camera3DProperties, Camera3DSegment, Camera3DTracks, CaptionSegment,
    CaptionSettings, CaptionsData, Color, CornerStyle, Crop, CursorConfiguration, ImageSegment,
    PaddingMode, ProjectConfiguration, SCREEN_MOTION_VERSION, ScreenMovementSpring,
    ShadowConfiguration, StyleOverrides, StyleSegment, TextSegment, TimelineConfiguration,
    TimelineSegment, XY, ZoomSegment,
};
use serde::Serialize;
use serde_json::json;

use crate::geometry::Rect;
use crate::plan::{Beat, BeatSheet, Look, Motion, Pace, Shot, Theme};
use crate::signals::{ClipSignals, Moment, MomentKind, Signals, Span};
use crate::taste::Taste;
use crate::taste::*;

const SCREEN_MAX_PADDING: f64 = 0.4;
const CAMERA_FOV: f64 = 45.0;
const OFFSCREEN_PAN: f64 = 8.0;
// A card starts a hair before the footage it follows ends. Started exactly
// on the end, float error can leave a sliver of timeline that belongs to
// neither, and the exporter reads that sliver as the end of the audio.
const CARD_LEAD_SECS: f64 = 1e-7;
const MIN_PIECE_SECS: f64 = 0.08;
const JOIN_GAP_SECS: f64 = 0.4;
const DEFAULT_FONT: &str = "Inter";
const EASE_OUT_HANDLE: [f64; 2] = [0.42, 0.0];
const EASE_IN_HANDLE: [f64; 2] = [0.58, 1.0];
const LINEAR_OUT_HANDLE: [f64; 2] = [0.0, 0.0];
const LINEAR_IN_HANDLE: [f64; 2] = [1.0, 1.0];
// A zoom at a cut is pinned for this long on its side of the cut, so the
// camera is already there when the shot starts and gone when it ends.
const CUT_PIN_SECS: f64 = 0.12;
const MIN_ZOOM: f64 = 1.02;
// A resting push never grows a shot by more than this, however long it runs.
const MAX_REST_PUSH: f64 = 0.12;
// Card lettering: about this much of its size per letter, and the share of
// the frame a line may take.
const LETTER_ADVANCE: f64 = 0.52;
const CARD_LINE_WIDTH: f64 = 0.84;
const CARD_MIN_SCALE: f64 = 0.7;
// A lean eases out to this share of where it started.
const LEAN_REST: f64 = 0.4;

#[derive(Clone, Debug)]
pub struct MusicTrack {
    /// Path of the audio file inside the project.
    pub path: String,
    pub name: String,
    pub duration: f64,
    /// The track's tempo, when known: seconds between beats and where the
    /// first one falls.
    pub beat: Option<[f64; 2]>,
}

/// The product's own mark, shown over the closing card.
#[derive(Clone, Debug)]
pub struct Logo {
    /// Path of the image inside the project.
    pub path: String,
    /// Width over height.
    pub aspect: f64,
}

#[derive(Clone, Debug, Default)]
pub struct CompileOptions {
    pub music: Option<MusicTrack>,
    pub font_family: Option<String>,
    pub logo: Option<Logo>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ShotReport {
    pub beat: usize,
    pub shot: &'static str,
    pub start: f64,
    pub end: f64,
    /// Recording ranges as `[start, end, speed]`.
    pub source: Vec<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Rect>,
}

#[derive(Clone, Debug)]
pub struct Compiled {
    pub config: ProjectConfiguration,
    pub duration: f64,
    pub shots: Vec<ShotReport>,
    /// Where the rules overrode the beat sheet, in plain words.
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    clip: u32,
    start: f64,
    end: f64,
    speed: f64,
}

impl Piece {
    fn output_len(&self) -> f64 {
        (self.end - self.start) / self.speed
    }
}

/// Where the camera sits: the point of the output frame it centers on, and
/// how much it magnifies the window.
#[derive(Clone, Copy, Debug)]
struct Pose {
    u: f64,
    v: f64,
    magnification: f64,
}

const WHOLE_WINDOW: Pose = Pose {
    u: 0.5,
    v: 0.5,
    magnification: 1.0,
};

/// How much of the output frame the window card takes at rest.
#[derive(Clone, Copy)]
struct Layout {
    width: f64,
    taste: &'static Taste,
}

impl Layout {
    fn of(clip: &ClipSignals, taste: &'static Taste) -> Self {
        let (width, height) = (f64::from(clip.frame_width), f64::from(clip.frame_height));
        let margin = 2.0 * (WINDOW_PADDING / 100.0 * SCREEN_MAX_PADDING) * width.max(height);
        let (canvas_width, _) = if width / height > OUTPUT_ASPECT {
            (width + margin, (width + margin) / OUTPUT_ASPECT)
        } else {
            ((height + margin) * OUTPUT_ASPECT, height + margin)
        };
        Self {
            width: width / canvas_width,
            taste,
        }
    }

    /// The zoom that fills the window with `rect` of it: the middle of what
    /// stays visible, never past the window's own edges.
    fn pose(&self, rect: Rect) -> Pose {
        let taste = self.taste;
        let magnification = (taste.close_fill_width / rect.w)
            .min(taste.close_fill_height / rect.h)
            .clamp(1.0, taste.max_magnification);
        let (x, y) = rect.center();
        let half = 0.5 / magnification;
        Pose {
            u: x.clamp(half, 1.0 - half),
            v: y.clamp(half, 1.0 - half),
            magnification,
        }
    }
}

fn same_framing(a: &Pose, b: &Pose) -> bool {
    let scale = (a.magnification / b.magnification).max(b.magnification / a.magnification);
    (a.u - b.u).abs().max((a.v - b.v).abs()) * a.magnification.min(b.magnification)
        < SAME_FRAMING_SHIFT
        && scale < SAME_FRAMING_SCALE
}

/// Whether what `next` frames is already comfortably in view from `current`,
/// in which case the camera stays where it is.
fn in_view(current: &Target, next: &Target) -> bool {
    current.pose.magnification >= STAY_MIN_MAGNIFICATION
        && next.pose.magnification <= current.pose.magnification * STAY_MAX_TIGHTER
        && next.rect.intersection_area(&current.rect) >= next.rect.area() * STAY_OVERLAP
}

fn parse_hex(hex: &str) -> Option<Color> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |index: usize| u16::from_str_radix(&hex[index..index + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

fn lightness(color: Color) -> f64 {
    (0.2126 * f64::from(color[0]) + 0.7152 * f64::from(color[1]) + 0.0722 * f64::from(color[2]))
        / 255.0
}

/// The backdrop's two colors and whether it reads as light. Left to itself it
/// follows the recording: a light interface sits on a soft light backdrop, a
/// dark one on a deeper, more colorful one so the window still stands out.
fn backdrop(look: &Look, light_interface: bool) -> (Color, Color, bool) {
    let (from, to) = look
        .backdrop
        .as_ref()
        .and_then(|[from, to]| Some((parse_hex(from)?, parse_hex(to)?)))
        .unwrap_or(match (look.theme, light_interface) {
            (Theme::Light, true) => ([248, 248, 252], [222, 217, 246]),
            (Theme::Light, false) => ([226, 222, 246], [168, 156, 226]),
            (Theme::Dark, true) => ([62, 56, 104], [24, 22, 44]),
            (Theme::Dark, false) => ([86, 70, 158], [30, 24, 62]),
        });
    let light = (lightness(from) + lightness(to)) / 2.0 > 0.55;
    (from, to, light)
}

fn subtract(span: Span, cuts: &[Span]) -> Vec<Span> {
    let mut kept = vec![span];
    for cut in cuts {
        kept = kept
            .into_iter()
            .flat_map(|piece| {
                if cut.end <= piece.start || cut.start >= piece.end {
                    return vec![piece];
                }
                let mut parts = Vec::new();
                if cut.start > piece.start {
                    parts.push(Span {
                        start: piece.start,
                        end: cut.start,
                    });
                }
                if cut.end < piece.end {
                    parts.push(Span {
                        start: cut.end,
                        end: piece.end,
                    });
                }
                parts
            })
            .collect();
    }
    kept
}

/// What one step asks for: its moments, which of them stay in the same place
/// as the one after, where each one's footage has to stop, and how it should
/// be paced.
#[derive(Clone, Copy)]
struct Footage<'a> {
    moments: &'a [&'a Moment],
    stays: &'a [bool],
    ceilings: &'a [f64],
    pace: Pace,
    min_len: f64,
    floor: f64,
    /// Where the footage starts when the step is cropped to one place on
    /// the page: once the page has stopped moving there.
    land: Option<f64>,
}

/// The footage for one step: the moments with dead time cut out, typing
/// played at a readable pace, and every result held long enough to be seen.
/// Never reaches back before `floor`, which is footage already shown, nor
/// past a moment's ceiling, which is where the next thing starts.
fn clip_pieces(taste: &Taste, clip: &ClipSignals, wanted: &Footage<'_>) -> Vec<Piece> {
    let Footage {
        moments,
        stays,
        ceilings,
        pace,
        min_len,
        floor,
        land,
    } = *wanted;
    let mut spans: Vec<Span> = Vec::new();
    let mut held: Vec<Span> = Vec::new();
    for (index, moment) in moments.iter().enumerate() {
        let same_place_next = stays.get(index).copied().unwrap_or(false);
        let hold = if same_place_next {
            taste.between_hold_secs
        } else if moment.result.is_some() {
            taste.travel_result_hold_secs
        } else {
            taste.result_hold_secs
        };
        let ceiling = ceilings.get(index).copied().unwrap_or(clip.duration);
        let hold_end = (moment.done + hold).min(clip.duration).min(ceiling);
        held.push(Span {
            start: (moment.done - 0.05).max(moment.at),
            end: hold_end,
        });
        let lead = if index == 0 {
            moment.start.min(moment.at - taste.min_lead_secs)
        } else {
            moment.start
        };
        let start = match land.filter(|_| index == 0) {
            Some(land) => land.max(floor),
            None => lead.max(floor).max(0.0).min(moment.at),
        };
        let span = Span {
            start,
            end: moment
                .end
                .min(moment.done.max(start) + taste.max_hold_secs)
                .max(hold_end)
                .min(clip.duration),
        };
        if span.is_empty() {
            continue;
        }
        match spans.last_mut() {
            Some(last) if span.start - last.end <= JOIN_GAP_SECS => {
                last.end = last.end.max(span.end);
            }
            _ => spans.push(span),
        }
    }

    let mut cuts: Vec<Span> = Vec::new();
    if pace != Pace::Real {
        cuts = clip
            .idle
            .iter()
            .filter(|idle| idle.len() > taste.idle_cut_secs)
            .map(|idle| Span {
                start: idle.start + IDLE_KEEP_HEAD,
                end: idle.end - IDLE_KEEP_TAIL,
            })
            .filter(|cut| !cut.is_empty())
            .flat_map(|cut| subtract(cut, &held))
            .filter(|cut| cut.len() > 0.2)
            .collect();
        spans = spans
            .into_iter()
            .flat_map(|span| subtract(span, &cuts))
            .collect();
    }

    let base_speed = if pace == Pace::Fast { 1.6 } else { 1.0 };
    let mut pieces = Vec::new();
    for span in spans {
        let mut cursor = span.start;
        if pace != Pace::Real {
            for burst in &clip.typing {
                let start = (burst.start - 0.05).max(span.start);
                let end = (burst.end + 0.1).min(span.end);
                if end - start < 0.3 || start < cursor {
                    continue;
                }
                if start > cursor {
                    pieces.push(Piece {
                        clip: clip.clip,
                        start: cursor,
                        end: start,
                        speed: base_speed,
                    });
                }
                let burst_span = Span {
                    start: burst.start,
                    end: burst.end,
                };
                let typed: f64 = subtract(burst_span, &cuts).iter().map(Span::len).sum();
                let target =
                    (f64::from(burst.keys) / taste.typing_keys_per_sec).max(taste.min_typing_secs);
                let speed = (typed / target)
                    .max(base_speed)
                    .clamp(1.0, taste.max_typing_speed);
                pieces.push(Piece {
                    clip: clip.clip,
                    start,
                    end,
                    speed: (speed * 100.0).round() / 100.0,
                });
                cursor = end;
            }
        }
        if span.end > cursor {
            pieces.push(Piece {
                clip: clip.clip,
                start: cursor,
                end: span.end,
                speed: base_speed,
            });
        }
    }
    pieces.retain(|piece| piece.end - piece.start >= MIN_PIECE_SECS);

    let total: f64 = pieces.iter().map(Piece::output_len).sum();
    if total < min_len
        && let Some(last) = pieces.last_mut()
    {
        let ceiling = ceilings.last().copied().unwrap_or(clip.duration);
        last.end = (last.end + (min_len - total) * last.speed)
            .min(clip.duration)
            .min(ceiling.max(last.end));
    }
    pieces
}

fn fill_distance() -> f64 {
    (1.0 / OUTPUT_ASPECT) / (CAMERA_FOV.to_radians() / 2.0).tan()
}

/// One stop of the camera: where it is at `time`, and whether it eased into
/// this stop from the one before or simply drifted there.
struct Stop {
    time: f64,
    pose: Pose,
    eased: bool,
}

/// A framing the camera should be on from `at`, pushing in at `push` a second.
struct Target {
    at: f64,
    pose: Pose,
    push: f64,
    /// The part of the window this framing shows.
    rect: Rect,
}

fn pushed(pose: Pose, push: f64, secs: f64) -> Pose {
    Pose {
        magnification: pose.magnification * (1.0 + (push * secs.max(0.0)).min(MAX_REST_PUSH)),
        ..pose
    }
}

/// The camera's path through one scene: it rests on each target while
/// pushing in, and travels to the next one with an ease when its time comes.
fn camera_stops(taste: &Taste, targets: &[Target], len: f64) -> Vec<Stop> {
    let Some(first) = targets.first() else {
        return Vec::new();
    };
    let mut stops = vec![Stop {
        time: 0.0,
        pose: first.pose,
        eased: false,
    }];
    let (mut resting, mut since, mut push) = (first.pose, 0.0, first.push);
    for (index, target) in targets.iter().enumerate().skip(1) {
        let leave = target.at.max(since);
        let limit = targets.get(index + 1).map_or(len, |next| next.at);
        let arrive = (leave + taste.move_secs).min(limit).min(len);
        if arrive - leave < 0.2 {
            continue;
        }
        stops.push(Stop {
            time: leave,
            pose: pushed(resting, push, leave - since),
            eased: false,
        });
        stops.push(Stop {
            time: arrive,
            pose: target.pose,
            eased: true,
        });
        (resting, since, push) = (target.pose, arrive, target.push);
    }
    if len - since > 1e-6 {
        stops.push(Stop {
            time: len,
            pose: pushed(resting, push, len - since),
            eased: false,
        });
    }
    stops
}

/// The zoom segment that holds `pose` from `start` to `end`. Its centre is
/// in the editor's travel space: 0 pins the view to the left or top edge of
/// the window and 1 to the right or bottom.
fn zoom_segment(start: f64, end: f64, pose: &Pose, pinned: bool) -> Option<ZoomSegment> {
    if end - start < 1e-4 || pose.magnification < MIN_ZOOM {
        return None;
    }
    let half = 0.5 / pose.magnification;
    let travel = |middle: f64| ((middle - half) / (1.0 - 2.0 * half)).clamp(0.0, 1.0);
    serde_json::from_value(json!({
        "start": start,
        "end": end,
        "amount": pose.magnification,
        "mode": { "manual": { "x": travel(pose.u), "y": travel(pose.v) } },
        "instantAnimation": pinned,
    }))
    .ok()
}

/// One scene as zoom segments back to back, so the editor's own zoom spring
/// carries the camera from each framing to the next. The first and last are
/// pinned at the cuts on either side of the scene.
fn scene_zooms(targets: &[Target], start: f64, end: f64) -> Vec<ZoomSegment> {
    let mut zooms = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let from = if index == 0 { start } else { start + target.at };
        let to = targets.get(index + 1).map_or(end, |next| start + next.at);
        let (first, last) = (index == 0, index + 1 == targets.len());
        let head = if first {
            (from + CUT_PIN_SECS).min(to)
        } else {
            from
        };
        let tail = if last {
            (to - CUT_PIN_SECS).max(head)
        } else {
            to
        };
        zooms.extend(zoom_segment(from, head, &target.pose, true));
        zooms.extend(zoom_segment(head, tail, &target.pose, false));
        zooms.extend(zoom_segment(tail, to, &target.pose, true));
    }
    zooms
}

/// A slight 3D lean for a shot nobody has to read closely: it starts leaned
/// and eases most of the way back while the camera pushes in.
#[derive(Clone, Copy, Default)]
struct Lean {
    tilt_x: f64,
    tilt_y: f64,
}

fn camera_segment(
    taste: &Taste,
    start: f64,
    end: f64,
    targets: &[Target],
    lean: Lean,
) -> Option<Camera3DSegment> {
    let stops = camera_stops(taste, targets, end - start);
    let first = stops.first()?;
    let fill = fill_distance();
    let value = |pose: &Pose, track: usize| match track {
        0 => fill / pose.magnification,
        1 => -(2.0 * pose.u - 1.0),
        _ => (2.0 * pose.v - 1.0) / OUTPUT_ASPECT,
    };
    let settle = |from: f64| -> Vec<Camera3DKeyframe> {
        if from.abs() < 1e-6 {
            return Vec::new();
        }
        vec![
            Camera3DKeyframe {
                time: 0.0,
                value: from,
                in_easing: Some(LINEAR_IN_HANDLE),
                out_easing: Some(LINEAR_OUT_HANDLE),
            },
            Camera3DKeyframe {
                time: end - start,
                value: from * LEAN_REST,
                in_easing: Some(EASE_IN_HANDLE),
                out_easing: Some(LINEAR_OUT_HANDLE),
            },
        ]
    };
    let track = |track: usize| -> Vec<Camera3DKeyframe> {
        stops
            .iter()
            .enumerate()
            .map(|(index, stop)| Camera3DKeyframe {
                time: stop.time,
                value: value(&stop.pose, track),
                in_easing: Some(if stop.eased {
                    EASE_IN_HANDLE
                } else {
                    LINEAR_IN_HANDLE
                }),
                out_easing: Some(if stops.get(index + 1).is_some_and(|next| next.eased) {
                    EASE_OUT_HANDLE
                } else {
                    LINEAR_OUT_HANDLE
                }),
            })
            .collect()
    };
    Some(Camera3DSegment {
        start,
        end,
        enabled: true,
        properties: Camera3DProperties {
            fov: CAMERA_FOV,
            zoom: value(&first.pose, 0),
            pan_x: value(&first.pose, 1),
            pan_y: value(&first.pose, 2),
            tilt_x: lean.tilt_x,
            tilt_y: lean.tilt_y,
            ..Default::default()
        },
        blur: Default::default(),
        tracks: Camera3DTracks {
            zoom: track(0),
            pan_x: track(1),
            pan_y: track(2),
            tilt_x: settle(lean.tilt_x),
            tilt_y: settle(lean.tilt_y),
            ..Default::default()
        },
        transition_in: 0.0,
        transition_out: 0.0,
    })
}

fn crop_of(rect: Rect, clip: &ClipSignals) -> Crop {
    let even = |value: f64, limit: u32| ((value.round() as u32) & !1).min(limit & !1);
    let width = even(rect.w * f64::from(clip.frame_width), clip.frame_width).max(2);
    let height = even(rect.h * f64::from(clip.frame_height), clip.frame_height).max(2);
    let x = even(
        rect.x * f64::from(clip.frame_width),
        clip.frame_width - width,
    );
    let y = even(
        rect.y * f64::from(clip.frame_height),
        clip.frame_height - height,
    );
    Crop {
        position: XY::new(x, y),
        size: XY::new(width, height),
    }
}

/// The padding that makes a cropped card take `fill` of the frame along the
/// axis that limits it, under proportional padding in a 16:9 frame.
fn padding_for_fill(crop: &Crop, fill: f64) -> f64 {
    let (width, height) = (f64::from(crop.size.x), f64::from(crop.size.y));
    let long = width.max(height);
    let limited = if width / height > OUTPUT_ASPECT {
        width
    } else {
        height
    };
    let factor = limited * (1.0 / fill - 1.0) / (2.0 * long);
    (factor / SCREEN_MAX_PADDING * 100.0).clamp(0.0, 100.0)
}

fn base_background(
    base: &ProjectConfiguration,
    colors: (Color, Color),
    light: bool,
) -> BackgroundConfiguration {
    let mut background = base.background.clone();
    background.source = BackgroundSource::Gradient {
        from: colors.0,
        to: colors.1,
        angle: 145,
        noise_intensity: None,
        noise_scale: None,
        animated: None,
        animation_speed: None,
    };
    background.blur = 0.0;
    background.padding = WINDOW_PADDING;
    background.padding_mode = PaddingMode::Proportional;
    background.rounding = WINDOW_ROUNDING;
    background.rounding_type = CornerStyle::Squircle;
    background.crop = None;
    background.display_position = None;
    background.shadow = 60.0;
    background.advanced_shadow = Some(ShadowConfiguration {
        size: 30.0,
        opacity: if light { 20.0 } else { 55.0 },
        blur: 48.0,
    });
    background
}

/// A dark window on a dark backdrop has no edge of its own, so it gets a
/// hairline.
fn hairline() -> BorderConfiguration {
    BorderConfiguration {
        enabled: true,
        width: 1.5,
        color: [255, 255, 255],
        opacity: 14.0,
    }
}

/// The backdrop and crop for a shot that lifts one part of the window out on
/// its own.
fn isolated_background(
    shot: Shot,
    focus: Rect,
    clip: &ClipSignals,
    layout: &Layout,
    base: &BackgroundConfiguration,
) -> BackgroundConfiguration {
    let mut styled = base.clone();
    if shot == Shot::Fullbleed {
        let rect = focus
            .at_least(0.3, 0.3)
            .with_aspect(OUTPUT_ASPECT, clip.frame_aspect());
        styled.crop = Some(crop_of(rect, clip));
        styled.padding = 0.0;
        styled.rounding = 0.0;
        styled.shadow = 0.0;
        styled.advanced_shadow = None;
        styled.border = None;
    } else {
        let rect = focus.at_least(0.12, 0.08).clamped();
        let crop = crop_of(rect, clip);
        let aspect = f64::from(crop.size.x) / f64::from(crop.size.y);
        let wanted = 0.6 + 0.22 * (rect.area() / 0.35).clamp(0.0, 1.0);
        let width_share = if aspect > OUTPUT_ASPECT {
            wanted
        } else {
            wanted * aspect / OUTPUT_ASPECT
        };
        let magnification = width_share / (rect.w * layout.width);
        let fill = wanted * (layout.taste.max_magnification / magnification).min(1.0);
        styled.padding = padding_for_fill(&crop, fill);
        styled.rounding = ISOLATED_ROUNDING;
        styled.crop = Some(crop);
    }
    styled
}

/// A planner's framing, grown where it would leave the action out of the
/// picture: every click stays in frame, and so does what a single small
/// moment opened or changed.
fn cover_action(focus: Rect, moments: &[&Moment]) -> Rect {
    let mut rect = focus;
    for moment in moments {
        if let Some([x, y]) = moment.point
            && !rect.contains(x, y)
        {
            rect = rect.union(Rect::around(x, y, 0.04, 0.04));
        }
    }
    if let [only] = moments
        && only.focus.area() < 0.25
    {
        rect = rect.union(only.focus);
    }
    rect.clamped()
}

fn output_time(pieces: &[Piece], start: f64, source: f64) -> f64 {
    let mut time = start;
    for piece in pieces {
        if source < piece.start {
            return time;
        }
        if source <= piece.end {
            return time + (source - piece.start) / piece.speed;
        }
        time += piece.output_len();
    }
    time
}

fn shot_name(shot: Shot) -> &'static str {
    match shot {
        Shot::Auto | Shot::Wide => "wide",
        Shot::Closeup => "closeup",
        Shot::Element => "element",
        Shot::Fullbleed => "fullbleed",
    }
}

/// A card's line, set so it never leaves one word alone on a second line: it
/// shrinks to fit the frame, and past a point breaks into two even lines.
fn card_lettering(text: &str, size: f64) -> (String, f64, usize) {
    let room = CARD_LINE_WIDTH * 1920.0;
    let width = |line: &str, size: f64| line.chars().count() as f64 * LETTER_ADVANCE * size;
    if width(text, size) <= room {
        return (text.to_string(), size, 1);
    }
    let fitted = room / (text.chars().count() as f64 * LETTER_ADVANCE);
    if fitted >= size * CARD_MIN_SCALE {
        return (text.to_string(), fitted, 1);
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let best = (1..words.len())
        .min_by_key(|&at| {
            let (first, second) = (words[..at].join(" "), words[at..].join(" "));
            (first.chars().count() as i64 - second.chars().count() as i64).abs()
        })
        .unwrap_or(0);
    if best == 0 {
        return (text.to_string(), fitted, 1);
    }
    let (first, second) = (words[..best].join(" "), words[best..].join(" "));
    let longest = width(&first, 1.0).max(width(&second, 1.0));
    (format!("{first}\n{second}"), size.min(room / longest), 2)
}

fn text_segment(value: serde_json::Value) -> Result<TextSegment, String> {
    serde_json::from_value(value).map_err(|error| format!("Failed to build text: {error}"))
}

/// One step of the recording after the rules have had their say: its
/// footage, how it is shot and what the camera should look at.
struct Step<'a> {
    beat: usize,
    clip: &'a ClipSignals,
    moments: Vec<&'a Moment>,
    pieces: Vec<Piece>,
    shot: Shot,
    focus: Rect,
    explicit_focus: bool,
    caption: Option<&'a str>,
}

enum Planned<'a> {
    Card {
        beat: usize,
        text: &'a str,
        subtext: Option<&'a str>,
        seconds: f64,
    },
    Step(Step<'a>),
}

/// Applies the rules to the beat sheet: every moment is shown once, a card
/// never follows a card, an empty whole-window shot becomes a framed one,
/// and each step gets footage that is long enough to read.
fn plan<'a>(
    taste: &'static Taste,
    signals: &'a Signals,
    sheet: &'a BeatSheet,
    notes: &mut Vec<String>,
) -> Result<Vec<Planned<'a>>, String> {
    let mut planned: Vec<Planned<'a>> = Vec::new();
    let mut used: HashSet<u32> = HashSet::new();
    let mut shown_until: Option<(u32, f64)> = None;

    for (index, beat) in sheet.beats.iter().enumerate() {
        let number = index + 1;
        match beat {
            Beat::Card {
                text,
                subtext,
                seconds,
            } => {
                if text.trim().is_empty() {
                    continue;
                }
                if matches!(planned.last(), Some(Planned::Card { .. })) {
                    notes.push(format!(
                        "Beat {number}: dropped a card that followed another card"
                    ));
                    continue;
                }
                planned.push(Planned::Card {
                    beat: number,
                    text: text.trim(),
                    subtext: subtext
                        .as_deref()
                        .map(str::trim)
                        .filter(|text| !text.is_empty()),
                    seconds: seconds
                        .filter(|seconds| seconds.is_finite())
                        .unwrap_or(taste.card_secs)
                        .clamp(1.6, 5.0),
                });
            }
            Beat::Clip {
                moments: ids,
                shot,
                focus,
                pace,
                caption,
            } => {
                let mut moments = ids
                    .iter()
                    .filter(|id| used.insert(**id))
                    .map(|id| {
                        signals
                            .moment(*id)
                            .ok_or_else(|| format!("Beat {number} names unknown moment {id}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                moments.sort_by(|a, b| a.start.total_cmp(&b.start));
                let Some(first) = moments.first().copied() else {
                    continue;
                };
                moments.retain(|moment| moment.clip == first.clip);
                let clip = signals
                    .clip(first.clip)
                    .ok_or_else(|| format!("Beat {number} names an unknown recording"))?;

                let explicit = focus.filter(Rect::is_valid);
                let own = moments
                    .iter()
                    .map(|moment| moment.focus)
                    .reduce(Rect::union)
                    .unwrap_or(Rect::FULL);
                let mut focus = explicit.map_or(own, |rect| cover_action(rect, &moments));
                let mut explicit_focus = explicit.is_some();

                let first_step = !planned.iter().any(|p| matches!(p, Planned::Step(_)));
                let typed = moments
                    .iter()
                    .any(|moment| matches!(moment.kind, MomentKind::Type | MomentKind::Press));
                let mut shot = match *shot {
                    Shot::Auto if first_step && !typed => Shot::Wide,
                    Shot::Auto if moments.iter().any(|moment| moment.result.is_some()) => {
                        Shot::Closeup
                    }
                    Shot::Auto if typed || focus.area() <= 0.12 => Shot::Closeup,
                    Shot::Auto if focus.area() <= 0.35 => Shot::Element,
                    Shot::Auto => Shot::Wide,
                    chosen => chosen,
                };
                let emptiest = moments
                    .iter()
                    .map(|moment| moment.fill)
                    .fold(1.0f32, f32::min);
                if shot == Shot::Wide && emptiest < MIN_WIDE_FILL {
                    shot = Shot::Closeup;
                    focus = moments
                        .iter()
                        .filter_map(|moment| moment.content)
                        .fold(own, Rect::union)
                        .clamped();
                    explicit_focus = true;
                    notes.push(format!(
                        "Beat {number}: the whole window is mostly empty, framed what is in it instead"
                    ));
                }

                if shot == Shot::Element {
                    let (x, y) = explicit.unwrap_or(focus).center();
                    let boxes = moments
                        .iter()
                        .flat_map(|moment| moment.containers.iter().copied())
                        .chain(explicit)
                        .filter(|container| {
                            container.area() >= ELEMENT_MIN_AREA
                                && container.area() <= ELEMENT_MAX_AREA
                                && container.contains(x, y)
                        });
                    let off = |rect: &Rect| (rect.area() / ELEMENT_IDEAL_AREA).ln().abs();
                    if let Some(container) = boxes.min_by(|a, b| off(a).total_cmp(&off(b))) {
                        focus = container;
                    }
                }

                let floor = shown_until
                    .filter(|(shown, _)| *shown == clip.clip)
                    .map_or(0.0, |(_, until)| until)
                    .min(first.at);
                let min_len = if matches!(shot, Shot::Element | Shot::Fullbleed) {
                    taste.min_cut_shot_secs
                } else {
                    taste.min_step_secs
                };
                let layout = Layout::of(clip, taste);
                let stays: Vec<bool> = moments
                    .windows(2)
                    .map(|pair| {
                        explicit_focus
                            || shot != Shot::Closeup
                            || same_framing(
                                &layout.pose(pair[0].focus),
                                &layout.pose(pair[1].focus),
                            )
                    })
                    .collect();
                let ceilings: Vec<f64> = moments
                    .iter()
                    .map(|moment| {
                        signals
                            .moments
                            .iter()
                            .filter(|next| {
                                next.clip == moment.clip
                                    && next.at > moment.at
                                    && matches!(
                                        next.kind,
                                        MomentKind::Click
                                            | MomentKind::Type
                                            | MomentKind::Press
                                            | MomentKind::Scroll
                                    )
                            })
                            .map(|next| next.start.max(moment.done))
                            .fold(clip.duration, f64::min)
                    })
                    .collect();
                let land = moments.first().and_then(|first| {
                    (matches!(shot, Shot::Element | Shot::Fullbleed)
                        && first.kind == MomentKind::Scroll)
                        .then_some(first.done)
                });
                let pieces = clip_pieces(
                    taste,
                    clip,
                    &Footage {
                        moments: &moments,
                        stays: &stays,
                        ceilings: &ceilings,
                        pace: *pace,
                        min_len,
                        floor,
                        land,
                    },
                );
                let Some(last) = pieces.last() else {
                    notes.push(format!("Beat {number}: no footage left to show"));
                    continue;
                };
                shown_until = Some((clip.clip, last.end));
                planned.push(Planned::Step(Step {
                    beat: number,
                    clip,
                    moments,
                    pieces,
                    shot,
                    focus,
                    explicit_focus,
                    caption: caption
                        .as_deref()
                        .map(str::trim)
                        .filter(|text| !text.is_empty()),
                }));
            }
        }
    }

    if !planned.iter().any(|p| matches!(p, Planned::Step(_))) {
        return Err("The beat sheet shows nothing from the recording".to_string());
    }
    Ok(planned)
}

/// The framings the camera visits during one step, in output time.
fn step_targets(step: &Step<'_>, start: f64, layout: &Layout) -> Vec<Target> {
    let taste = layout.taste;
    if step.shot != Shot::Closeup {
        return vec![Target {
            at: start,
            pose: WHOLE_WINDOW,
            push: taste.push_wide,
            rect: Rect::FULL,
        }];
    }
    let close = |at: f64, rect: Rect| Target {
        at,
        pose: layout.pose(rect),
        push: taste.push_close,
        rect,
    };
    if step.explicit_focus {
        return vec![close(start, step.focus)];
    }
    if let [only] = step.moments.as_slice()
        && let (Some(action), Some(result)) = (only.action, only.result)
    {
        return vec![
            close(start, action),
            close(output_time(&step.pieces, start, only.at + 0.15), result),
        ];
    }
    let mut framed: Vec<(f64, Rect)> = Vec::new();
    for moment in &step.moments {
        match framed.last_mut() {
            Some((_, rect)) if same_framing(&layout.pose(*rect), &layout.pose(moment.focus)) => {
                *rect = rect.union(moment.focus);
            }
            Some(_) => framed.push((output_time(&step.pieces, start, moment.start), moment.focus)),
            None => framed.push((start, moment.focus)),
        }
    }
    framed
        .into_iter()
        .map(|(at, rect)| close(at, rect))
        .collect()
}

/// Drops framings the camera would barely rest on, and moves that would not
/// read as moves.
fn settle(taste: &Taste, targets: Vec<Target>, end: f64) -> Vec<Target> {
    let mut settled: Vec<Target> = Vec::new();
    for target in targets {
        let Some(last) = settled.last() else {
            settled.push(target);
            continue;
        };
        if same_framing(&last.pose, &target.pose)
            || end - target.at < taste.min_framing_secs * 0.6
            || in_view(last, &target)
        {
            continue;
        }
        if target.at - last.at < taste.min_framing_secs {
            let at = last.at;
            settled.pop();
            settled.push(Target { at, ..target });
        } else {
            settled.push(target);
        }
    }
    settled
}

fn report_step(
    step: &Step<'_>,
    start: f64,
    end: f64,
    shots: &mut Vec<ShotReport>,
    captions: &mut Vec<CaptionSegment>,
) -> Result<(), String> {
    if let Some(caption) = step.caption
        && let Some(piece) = step
            .pieces
            .iter()
            .max_by(|a, b| a.output_len().total_cmp(&b.output_len()))
    {
        let (from, to) = (
            piece.start + 0.1 * piece.speed,
            piece.end - 0.1 * piece.speed,
        );
        if to - from > 0.5 {
            captions.push(CaptionSegment {
                id: format!("step-{}", captions.len() + 1),
                start: from as f32,
                end: to as f32,
                text: caption.split_whitespace().collect::<Vec<_>>().join(" "),
                words: Vec::new(),
                recording_clip: Some(piece.clip),
            });
        }
    }
    shots.push(ShotReport {
        beat: step.beat,
        shot: shot_name(step.shot),
        start,
        end,
        source: step
            .pieces
            .iter()
            .map(|piece| [piece.start, piece.end, piece.speed])
            .collect(),
        focus: Some(step.focus),
    });
    Ok(())
}

fn push_pieces(pieces: &[Piece], segments: &mut Vec<TimelineSegment>, time: &mut f64) {
    for piece in pieces {
        segments.push(TimelineSegment {
            recording_clip: piece.clip,
            timescale: piece.speed,
            start: piece.start,
            end: piece.end,
            ..Default::default()
        });
        *time += piece.output_len();
    }
}

pub fn compile(
    base: &ProjectConfiguration,
    signals: &Signals,
    sheet: &BeatSheet,
    options: &CompileOptions,
) -> Result<Compiled, String> {
    let mut notes = Vec::new();
    let taste = Taste::of(sheet.look.style);
    let planned = plan(taste, signals, sheet, &mut notes)?;

    let light_interface = signals
        .clips
        .first()
        .and_then(|clip| clip.luma)
        .is_none_or(|luma| luma >= 0.45);
    let (from, to, light_backdrop) = backdrop(&sheet.look, light_interface);
    let mut background = base_background(base, (from, to), light_backdrop);
    if !light_interface && !light_backdrop {
        background.border = Some(hairline());
    }
    let ink = if light_backdrop { "#14151a" } else { "#ffffff" };
    let font = options.font_family.as_deref().unwrap_or(DEFAULT_FONT);
    let accent = sheet
        .look
        .accent
        .as_deref()
        .filter(|hex| parse_hex(hex).is_some())
        .map(str::to_string);
    let lean = |angles: [f64; 2]| {
        let scale = if sheet.look.motion == Motion::Cinematic {
            1.5
        } else {
            1.0
        };
        Lean {
            tilt_x: angles[0] * scale,
            tilt_y: angles[1] * scale,
        }
    };

    let mut segments: Vec<TimelineSegment> = Vec::new();
    let mut styles: Vec<StyleSegment> = Vec::new();
    let mut texts: Vec<TextSegment> = Vec::new();
    let mut images: Vec<ImageSegment> = Vec::new();
    // Where the music starts playing from, and its beat, so cards can end on
    // one. Set by the first card; later cards stretch to the next beat.
    let tempo = options
        .music
        .as_ref()
        .filter(|_| sheet.look.music && taste.cut_on_beat)
        .and_then(|music| music.beat)
        .filter(|[every, _]| *every > 0.2);
    let mut music_lead: Option<f64> = None;
    let mut cameras: Vec<Camera3DSegment> = Vec::new();
    let mut zooms: Vec<ZoomSegment> = Vec::new();
    let mut captions: Vec<CaptionSegment> = Vec::new();
    let mut shots: Vec<ShotReport> = Vec::new();
    let mut time = 0.0f64;

    let first_step = planned.iter().find_map(|planned| match planned {
        Planned::Step(step) => Some(step),
        Planned::Card { .. } => None,
    });
    if matches!(planned.first(), Some(Planned::Card { .. }))
        && let Some(step) = first_step
        && let Some(piece) = step.pieces.first()
        && piece.start >= taste.opening_secs * 0.6
        && step
            .moments
            .iter()
            .all(|moment| moment.fill >= MIN_WIDE_FILL)
    {
        let opening = Piece {
            clip: piece.clip,
            start: (piece.start - taste.opening_secs).max(0.0),
            end: piece.start,
            speed: 1.0,
        };
        push_pieces(&[opening], &mut segments, &mut time);
        cameras.extend(camera_segment(
            taste,
            0.0,
            time,
            &[Target {
                at: 0.0,
                pose: WHOLE_WINDOW,
                push: taste.push_opening,
                rect: Rect::FULL,
            }],
            lean(taste.opening_lean),
        ));
        shots.push(ShotReport {
            beat: 0,
            shot: "opening",
            start: 0.0,
            end: time,
            source: vec![[opening.start, opening.end, 1.0]],
            focus: None,
        });
    }

    let mut index = 0;
    while index < planned.len() {
        match &planned[index] {
            Planned::Card {
                beat,
                text,
                subtext,
                seconds,
            } => {
                let start = (time - CARD_LEAD_SECS).max(0.0);
                let last = index + 1 == planned.len();
                let mut end = time + seconds;
                if let Some([every, first]) = tempo {
                    match music_lead {
                        // The music is slid so this cut lands on a beat.
                        None => music_lead = Some((first - end).rem_euclid(every)),
                        Some(lead) => {
                            let late = (end + lead - first).rem_euclid(every);
                            if late > 0.02 && !last {
                                end += every - late;
                            }
                        }
                    }
                }
                let lockup = last && subtext.is_some();
                let logo = options.logo.as_ref().filter(|_| lockup);
                if let Some(logo) = logo {
                    let height = 0.17;
                    images.push(ImageSegment {
                        start: start + 0.05,
                        end,
                        track: 0,
                        enabled: true,
                        path: logo.path.clone(),
                        name: "Logo".to_string(),
                        center: XY::new(0.5, 0.36),
                        size: XY::new(height * logo.aspect / OUTPUT_ASPECT, height),
                        lock_aspect: true,
                        ..Default::default()
                    });
                }
                let lift = if logo.is_some() { 0.08 } else { 0.0 };
                let (text, card_size, lines) = card_lettering(text, taste.card_font_size);
                texts.push(text_segment(json!({
                    "start": start,
                    "end": end,
                    "track": 0,
                    "content": text,
                    "center": { "x": 0.5, "y": if subtext.is_some() { 0.47 + lift } else { 0.5 } },
                    "size": { "x": 0.9, "y": 0.085 * lines as f64 * card_size / 64.0 },
                    "fontFamily": font,
                    "fontSize": card_size,
                    "fontWeight": taste.card_font_weight,
                    "color": ink,
                    "letterSpacing": -0.5 * card_size / 64.0,
                    "animationIn": "words",
                    "animationOut": if last { "none" } else { "fade" },
                    "animationInDuration": 0.7,
                    "animationOutDuration": 0.25,
                    "layout": "fullscreen",
                    "layoutTransition": 0.05,
                }))?);
                if let Some(subtext) = subtext {
                    texts.push(text_segment(json!({
                        "start": start + 0.35,
                        "end": end,
                        "track": 1,
                        "content": subtext,
                        "center": { "x": 0.5, "y": 0.57 + lift + 0.02 * (taste.card_font_size / 64.0 - 1.0) },
                        "size": { "x": 0.7, "y": 0.05 },
                        "fontFamily": font,
                        "fontSize": if lockup { 40.0 } else { 30.0 } * (taste.card_font_size / 64.0).sqrt(),
                        "fontWeight": 400.0,
                        "color": if lockup { accent.as_deref().unwrap_or(ink) } else { ink },
                        "opacity": if lockup && accent.is_some() { 1.0 } else { 0.62 },
                        "animationIn": "fade",
                        "animationOut": if last { "none" } else { "fade" },
                        "animationInDuration": 0.4,
                        "animationOutDuration": 0.25,
                    }))?);
                }
                cameras.push(Camera3DSegment {
                    start: time,
                    end,
                    enabled: true,
                    properties: Camera3DProperties {
                        fov: CAMERA_FOV,
                        zoom: fill_distance(),
                        pan_x: OFFSCREEN_PAN,
                        ..Default::default()
                    },
                    blur: Default::default(),
                    tracks: Camera3DTracks::default(),
                    transition_in: 0.0,
                    transition_out: 0.0,
                });
                shots.push(ShotReport {
                    beat: *beat,
                    shot: "card",
                    start: time,
                    end,
                    source: Vec::new(),
                    focus: None,
                });
                time = end;
                index += 1;
            }
            Planned::Step(step) if matches!(step.shot, Shot::Element | Shot::Fullbleed) => {
                let start = time;
                push_pieces(&step.pieces, &mut segments, &mut time);
                styles.push(StyleSegment {
                    start,
                    end: time,
                    track: 0,
                    enabled: true,
                    name: "Shot".to_string(),
                    overrides: StyleOverrides {
                        background: Some(isolated_background(
                            step.shot,
                            step.focus,
                            step.clip,
                            &Layout::of(step.clip, taste),
                            &background,
                        )),
                        ..Default::default()
                    },
                });
                cameras.extend(camera_segment(
                    taste,
                    start,
                    time,
                    &[Target {
                        at: 0.0,
                        pose: WHOLE_WINDOW,
                        push: taste.push_isolated,
                        rect: Rect::FULL,
                    }],
                    lean(taste.isolated_lean),
                ));
                report_step(step, start, time, &mut shots, &mut captions)?;
                index += 1;
            }
            Planned::Step(first) => {
                let scene_start = time;
                let layout = Layout::of(first.clip, taste);
                let mut targets: Vec<Target> = Vec::new();
                while let Some(Planned::Step(step)) = planned.get(index)
                    && !matches!(step.shot, Shot::Element | Shot::Fullbleed)
                    && step.clip.clip == first.clip.clip
                {
                    let start = time;
                    push_pieces(&step.pieces, &mut segments, &mut time);
                    targets.extend(
                        step_targets(step, start, &layout)
                            .into_iter()
                            .map(|target| Target {
                                at: target.at - scene_start,
                                ..target
                            }),
                    );
                    report_step(step, start, time, &mut shots, &mut captions)?;
                    index += 1;
                }
                let targets = settle(taste, targets, time - scene_start);
                let scene = scene_zooms(&targets, scene_start, time);
                if scene.is_empty() {
                    // Nothing to travel to: the whole window, pushing in.
                    cameras.extend(camera_segment(
                        taste,
                        scene_start,
                        time,
                        &[Target {
                            at: 0.0,
                            pose: WHOLE_WINDOW,
                            push: taste.push_wide,
                            rect: Rect::FULL,
                        }],
                        Lean::default(),
                    ));
                }
                zooms.extend(scene);
            }
        }
    }

    let mut timeline: TimelineConfiguration =
        serde_json::from_value(json!({ "segments": [], "zoomSegments": [] }))
            .map_err(|error| format!("Failed to build timeline: {error}"))?;
    timeline.segments = segments;
    timeline.style_segments = styles;
    timeline.text_segments = texts;
    timeline.camera3d_segments = cameras;
    timeline.image_segments = images;
    timeline.zoom_segments = zooms;

    if let Some(music) = options.music.as_ref().filter(|_| sheet.look.music) {
        timeline.audio_segments = vec![AudioTrackSegment {
            start: 0.0,
            end: time,
            track: 0,
            path: music.path.clone(),
            name: Some(music.name.clone()),
            enabled: true,
            trim_start: music_lead.unwrap_or(0.0),
            volume_db: taste.music_db,
            fade_in: 0.4,
            fade_out: 1.6_f64.min(time / 3.0),
            duration: Some(music.duration),
        }];
    }

    let mut config = base.clone();
    config.aspect_ratio = Some(AspectRatio::Wide);
    config.background = background;
    // The motion new recordings get: the quicker zoom spring with its blur,
    // and the larger cursor that trails the pointer and leans into presses.
    let cursor = CursorConfiguration::for_new_project();
    config.cursor.size = cursor.size;
    config.cursor.animation_style = cursor.animation_style;
    config.cursor.tension = cursor.tension;
    config.cursor.mass = cursor.mass;
    config.cursor.friction = cursor.friction;
    config.cursor.follow = cursor.follow;
    config.cursor.press_animation = cursor.press_animation;
    config.cursor.interaction_anchors = cursor.interaction_anchors;
    config.cursor.motion_blur = cursor.motion_blur;
    config.screen_motion_blur = cursor.motion_blur;
    config.screen_movement_spring = ScreenMovementSpring::NEW_PROJECT;
    config.screen_motion_version = SCREEN_MOTION_VERSION;
    if !captions.is_empty() {
        let settings = CaptionSettings {
            enabled: true,
            active_word_highlight: false,
            ..config
                .captions
                .as_ref()
                .map(|captions| captions.settings.clone())
                .filter(|settings| settings.preset == "soft")
                .unwrap_or_default()
        };
        config.captions = Some(CaptionsData {
            segments: captions,
            settings,
            source_timed: true,
        });
    }
    config.cursor.hide_when_idle = true;
    config.cursor.hide_when_idle_delay = IDLE_CURSOR_SECS;
    config.cursor.ripple.enabled = true;
    config.cursor.ripple.size = 0.6;
    config.cursor.ripple.strength = 0.55;
    config.timeline = Some(timeline);

    Ok(Compiled {
        config,
        duration: time,
        shots,
        notes,
    })
}
