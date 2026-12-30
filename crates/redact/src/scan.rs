//! Per-frame analysis of one display segment. Every frame's changed tiles go
//! through the detector. Each distinct line is read once and found again by
//! its pixels. Lines keep an identity
//! across frames, so a string found sensitive in any frame is hidden over the
//! line's whole life, including frames where only part of it was readable.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Instant,
};

use cap_project::{
    RedactCategory,
    redaction::{RedactionKey, RedactionRegion},
};

use crate::{
    analyze::{Models, Stats, join_same_masks, merge_overlapping, region_id, simplify_keys},
    classify::{
        Finding, LineContext, classify_frame_with, classify_line, classify_line_with_alternatives,
    },
    frames::{self, Convert},
    image::{GrayImage, Rect, RgbImage},
    model::{DetectStarter, PendingDetect},
    motion::{ChangeMap, Flow, TILE, diff_tiles, mean_difference},
};

/// The scan's mechanisms. All are on in every normal build; a build with the
/// `ablation` feature reads `CAP_REDACT_OFF=name,...` to turn some off and
/// measure what each one is worth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switches {
    /// Reuse the reading of a line whose pixels were read before.
    pub cache: bool,
    /// Detect only changed tiles (off: the whole frame on any change).
    pub tiles: bool,
    /// Hide a line over its whole life once any reading of it is sensitive.
    pub propagate: bool,
    /// Pad each sensitive span by about a character on both sides.
    pub pad: bool,
    /// Hide readings that share a long run of characters with a sensitive
    /// string found anywhere in the recording.
    pub known: bool,
    /// Join boxes on one row separated by less than half a line height (a
    /// detector splitting a large monospace line inside a token).
    pub rowmerge: bool,
    /// Detect a line again along its row when it runs out of the changed
    /// region it was found in.
    pub strips: bool,
    /// Also match strict patterns in the reading the recogniser's runner-up
    /// characters make.
    pub alternatives: bool,
    /// Detect a frame's regions again at the frame's own scale while the
    /// adaptive scale is lowered, for text too small to be found there.
    pub finepass: bool,
    /// Default categories masked only where the line's own read hits, held
    /// up to this many frames over noisy reads of the value (0: off).
    pub strict: usize,
    /// With `strict`, a read holding a strict hit's whole value hits too.
    pub strict_known: bool,
}

impl Switches {
    #[cfg(not(feature = "ablation"))]
    pub fn all_on() -> Self {
        Self::with_off("")
    }

    #[cfg(feature = "ablation")]
    pub fn from_env() -> Self {
        let mut switches = Self::with_off(&std::env::var("CAP_REDACT_OFF").unwrap_or_default());
        switches.strict = std::env::var("CAP_REDACT_STRICT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(switches.strict);
        switches.strict_known = std::env::var("CAP_REDACT_STRICT_KNOWN").is_ok_and(|v| v == "1");
        switches
    }

    #[cfg(not(feature = "ablation"))]
    pub fn from_env() -> Self {
        Self::all_on()
    }

    fn with_off(off: &str) -> Self {
        let on = |name: &str| !off.split(',').any(|item| item.trim() == name);
        Self {
            cache: on("cache"),
            tiles: on("tiles"),
            propagate: on("propagate"),
            pad: on("pad"),
            strips: on("strips"),
            rowmerge: on("rowmerge"),
            known: on("known"),
            alternatives: on("alternatives"),
            finepass: on("finepass"),
            strict: STRICT_HOLD_FRAMES,
            strict_known: false,
        }
    }
}

const THUMB_BLOCK: usize = 8;
/// Mean and per-block luma differences under which two crops are the same
/// line re-encoded.
const THUMB_MEAN: u32 = 7;
const THUMB_BLOCK_MAX: u32 = 16;
const CACHE_LIMIT: usize = 6000;
const LINE_BLOCK: usize = 16;
/// How far, in line heights, a line cut by its region's edge is detected
/// again on either side.
const STRIP_REACH: f32 = 20.0;
/// Sensitive strings remembered for matching other readings: categories
/// without shared boilerplate (unlike links and names), at least this long.
const KNOWN_CATEGORIES: [RedactCategory; 5] = [
    RedactCategory::Secret,
    RedactCategory::Card,
    RedactCategory::Phone,
    RedactCategory::Ip,
    RedactCategory::Email,
];
const KNOWN_MIN_LEN: usize = 8;
/// Line height, in detector pixels, that the adaptive scale aims the
/// smaller quarter of on-screen text at, its floor, and how many recent
/// lines it looks at.
const TEXT_HEIGHT: f32 = 24.0;
const MIN_DETECT_SCALE: f32 = 0.35;
const HEIGHT_SAMPLES: usize = 200;
/// How long before the next frame a held mask lets go (keys need distinct
/// times).
const HOLD: f64 = 1e-4;
/// Lines of at most this many characters are hidden whole once any part of
/// them is sensitive.
const SHORT_LINE: usize = 32;
/// A mask whose line showed its category in its own text holds through a gap
/// of at most this many frames to the next such mask at the same spot.
const BRIDGE_FRAMES: usize = 30;
/// Box height in frame pixels from which the row merge accepts uneven boxes.
const LARGE_TEXT: f32 = 28.0;
const KNOWN_MIN_SHARED: usize = 10;
/// A re-read line starts a new identity only when the recogniser is at least
/// this sure of its new text and the text has at least this many characters.
const NEW_TEXT_CONFIDENCE: f32 = 0.9;
const NEW_TEXT_MIN_CHARS: usize = 4;
/// Share of a known string a run from its middle must cover to match.
const KNOWN_MOST: f32 = 0.6;
/// A phone read for at most this long, seconds, over characters the same
/// line shows as a valid IPv4 address for at least [`ADDRESS_MIN`], is a
/// misread of the address (a line read mid-scroll or as it leaves).
const MISREAD_MAX: f64 = 0.25;
const ADDRESS_MIN: f64 = 1.0;
/// Frame pixels from the left or right edge within which a line is cut by it.
const EDGE: f32 = 3.0;
/// Characters of a known string that a line cut by the frame's edge must show
/// on its cut side.
const EDGE_MIN_SHARED: usize = 4;
/// Mean luma difference under which a block of a line is unchanged
/// (re-encoding noise), well under one changed character's.
const LINE_BLOCK_MEAN: u32 = 8;

struct Reading {
    text: String,
    /// Each character's x-span as a fraction of the line's width.
    spans: Vec<(f32, f32)>,
    own: Vec<Finding>,
    /// The line ran into the frame's left or right edge when it was read, so
    /// its text may be the end or the start of a longer string.
    cut_left: bool,
    cut_right: bool,
    /// How sure the recogniser was of the text (mean peak probability).
    confidence: f32,
}

/// A line's full-resolution luma crop.
struct Thumb {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    /// Running sums of whole columns: `columns[x]` is the sum of every pixel
    /// left of column `x`.
    columns: Vec<u32>,
}

impl Thumb {
    fn new(width: usize, height: usize, pixels: Vec<u8>) -> Self {
        let mut columns = vec![0u32; width + 1];
        for row in pixels.chunks_exact(width) {
            for (x, value) in row.iter().enumerate() {
                columns[x + 1] += u32::from(*value);
            }
        }
        for x in 0..width {
            columns[x + 1] += columns[x];
        }
        Self {
            width,
            height,
            pixels,
            columns,
        }
    }

    /// Sum of the pixels in columns `x0..x1` and rows `y0..y1`, from the
    /// column sums less the few rows outside `y0..y1`.
    fn block_sum(&self, x0: usize, x1: usize, y0: usize, y1: usize) -> u32 {
        let mut sum = self.columns[x1] - self.columns[x0];
        for y in (0..y0).chain(y1..self.height) {
            sum -= self.pixels[y * self.width + x0..y * self.width + x1]
                .iter()
                .map(|v| u32::from(*v))
                .sum::<u32>();
        }
        sum
    }
}

struct CacheEntry {
    thumb: Thumb,
    reading: u32,
}

#[derive(Default)]
struct ReadCache {
    entries: VecDeque<CacheEntry>,
}

impl ReadCache {
    fn find(&self, thumb: &Thumb) -> Option<u32> {
        self.entries
            .iter()
            .rev()
            .find(|entry| {
                entry.thumb.width.abs_diff(thumb.width) <= 4
                    && entry.thumb.height.abs_diff(thumb.height) <= 3
                    && thumbs_match(&entry.thumb, thumb)
            })
            .map(|entry| entry.reading)
    }

    fn insert(&mut self, thumb: Thumb, reading: u32) {
        self.entries.push_back(CacheEntry { thumb, reading });
        if self.entries.len() > CACHE_LIMIT {
            self.entries.pop_front();
        }
    }
}

/// Whether two crops show the same pixels, allowing the detector's box to
/// sit up to two pixels differently.
fn thumbs_match(a: &Thumb, b: &Thumb) -> bool {
    (-2..=2).any(|dy| (-2..=2).any(|dx| aligned_match(a, b, dx, dy)))
}

/// Whether `b` matches `a` with `b`'s pixel (x, y) at `a`'s (x + dx, y + dy).
fn aligned_match(a: &Thumb, b: &Thumb, dx: i32, dy: i32) -> bool {
    let x_start = (-dx).max(0) as usize;
    let x_end = (a.width as i32 - dx).min(b.width as i32);
    let y_start = (-dy).max(0) as usize;
    let y_end = (a.height as i32 - dy).min(b.height as i32);
    if x_end <= x_start as i32 || y_end <= y_start as i32 {
        return false;
    }
    let (x_end, y_end) = (x_end as usize, y_end as usize);
    if x_end - x_start + 4 < a.width.max(b.width) || y_end - y_start + 3 < a.height.max(b.height) {
        return false;
    }
    let (ya0, ya1) = ((y_start as i32 + dy) as usize, (y_end as i32 + dy) as usize);
    let shift = |x: usize| (x as i32 + dx) as usize;
    // The difference of two blocks' sums is at most the sum of their pixel
    // differences, so a block (or the whole overlap) whose sums are too far
    // apart fails below without comparing its pixels.
    let count = ((x_end - x_start) * (y_end - y_start)) as u32;
    let gap = |x0: usize, x1: usize| {
        a.block_sum(shift(x0), shift(x1), ya0, ya1)
            .abs_diff(b.block_sum(x0, x1, y_start, y_end))
    };
    if gap(x_start, x_end) / count > THUMB_MEAN {
        return false;
    }
    let mut column = x_start;
    while column < x_end {
        let block_end = (column + THUMB_BLOCK).min(x_end);
        let pixels = ((block_end - column) * (y_end - y_start)) as u32;
        if gap(column, block_end) / pixels > THUMB_BLOCK_MAX {
            return false;
        }
        column = block_end;
    }
    let mut total = 0u64;
    let mut count = 0u64;
    let mut column = x_start;
    while column < x_end {
        let block_end = (column + THUMB_BLOCK).min(x_end);
        let mut sum = 0u32;
        for y in y_start..y_end {
            let ya = (y as i32 + dy) as usize;
            let row_a = &a.pixels[ya * a.width + shift(column)..ya * a.width + shift(block_end)];
            let row_b = &b.pixels[y * b.width + column..y * b.width + block_end];
            sum += row_a
                .iter()
                .zip(row_b)
                .map(|(p, q)| u32::from(p.abs_diff(*q)))
                .sum::<u32>();
        }
        let pixels = ((block_end - column) * (y_end - y_start)) as u32;
        if sum / pixels > THUMB_BLOCK_MAX {
            return false;
        }
        total += u64::from(sum);
        count += u64::from(pixels);
        column = block_end;
    }
    total / count.max(1) <= u64::from(THUMB_MEAN)
}

/// The line's full-resolution luma, the read cache's key.
fn thumbnail(luma: &GrayImage, rect: Rect) -> Option<Thumb> {
    let rect = rect.clamp_to(luma.width, luma.height);
    let (x0, y0) = (rect.x.round() as usize, rect.y.round() as usize);
    let width = (rect.w.round() as usize).min(luma.width as usize - x0);
    let height = (rect.h.round() as usize).min(luma.height as usize - y0);
    if width < 2 || height < 2 {
        return None;
    }
    let stride = luma.width as usize;
    let mut pixels = Vec::with_capacity(width * height);
    for y in y0..y0 + height {
        pixels.extend_from_slice(&luma.data[y * stride + x0..y * stride + x0 + width]);
    }
    Some(Thumb::new(width, height, pixels))
}

struct Run {
    t0: f64,
    t1: f64,
    rect: Rect,
    reading: u32,
}

#[derive(Default)]
struct Identity {
    runs: Vec<Run>,
    /// Findings per reading of the line, from the line itself and from the
    /// lines around it when it was read.
    findings: HashMap<u32, Vec<Finding>>,
    /// The categories in `findings`, kept as findings are added so a fresh
    /// read need not walk them all.
    categories: HashSet<RedactCategory>,
    /// With `strict`: emails joined across a wrap per reading.
    strict_joins: HashMap<u32, Vec<Finding>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LineState {
    Same,
    Touched,
}

struct Live {
    identity: usize,
    rect: Rect,
    reading: u32,
    state: LineState,
}

/// A frame after [`Prep::prepare`], waiting for [`Scan::finish`].
pub struct Prepared {
    time: f64,
    video: ffmpeg::frame::Video,
    luma: Arc<GrayImage>,
    previous_luma: Option<Arc<GrayImage>>,
    changed: ChangeMap,
    duplicate: bool,
    rois: Vec<Rect>,
    rgb: Option<(RgbImage, bool)>,
    pending: Option<PendingDetect>,
    /// The same regions at the frame's scale while [`Scan::detect_scale`] is
    /// lower, for text too small to be found there.
    fine: Option<PendingDetect>,
}

/// Frames before [`LOOKAHEAD`] + 1 have been finished: the detector scale
/// [`Prep::prepare`] uses for a frame is the one the line heights gave
/// after the frame that many frames earlier.
pub const LOOKAHEAD: usize = 3;

impl Prepared {
    pub fn time(&self) -> f64 {
        self.time
    }
}

/// The change map, regions and detection start of each frame, on its own
/// thread: it needs only the previous frames' pixels and the detector scale.
pub struct Prep {
    width: u32,
    height: u32,
    to_track: f32,
    det_scale: f32,
    switches: Switches,
    previous: Option<Arc<GrayImage>>,
    previous_luma: Option<Arc<GrayImage>>,
}

impl Prep {
    /// The part of a frame's analysis that does not depend on the lines
    /// found so far: what changed, the regions with new content,
    /// and the start of their detection (on the GPU it runs while the next
    /// frames are prepared). [`Scan::finish`] completes the frame.
    /// `scale` is [`Scan::detect_scale`] after the frame
    /// [`LOOKAHEAD`] + 1 frames earlier was finished (the scale the line
    /// heights gave at that point).
    pub fn prepare(
        &mut self,
        starter: Option<&mut DetectStarter>,
        frames: &mut Convert,
        frame: frames::Frame,
        gray: Arc<GrayImage>,
        scale: f32,
        stats: &mut Stats,
    ) -> anyhow::Result<Prepared> {
        let time = frame.time;
        let started = Instant::now();
        let previous = self.previous.replace(gray.clone());
        let (tw, th) = (gray.width, gray.height);
        let mut first_changed = previous.as_ref().map(|p| diff_tiles(p, &gray));
        if let (Some(changed), Some(previous_luma)) = (&first_changed, &self.previous_luma)
            && changed.is_empty()
        {
            stats.duplicates += 1;
            stats.track += started.elapsed();
            return Ok(Prepared {
                time,
                video: frame.video,
                luma: previous_luma.clone(),
                previous_luma: Some(previous_luma.clone()),
                changed: ChangeMap::new(tw, th),
                duplicate: true,
                rois: Vec::new(),
                rgb: None,
                pending: None,
                fine: None,
            });
        }
        let luma_started = Instant::now();
        let luma = Arc::new(frames.luma(&frame.video)?);
        stats.gray += luma_started.elapsed();
        let previous_luma = self.previous_luma.replace(luma.clone());
        let (changed, novel) = match (&previous, &previous_luma) {
            (None, _) | (_, None) => {
                let full = ChangeMap::full(tw, th);
                (full.clone(), full)
            }
            (Some(previous), Some(_)) => {
                let changed = first_changed
                    .take()
                    .unwrap_or_else(|| diff_tiles(previous, &gray));
                let novel = if self.switches.tiles {
                    changed.clone()
                } else {
                    ChangeMap::full(tw, th)
                };
                (changed, novel)
            }
        };

        let from_track = 1.0 / self.to_track;
        let rois = tile_blocks(&novel)
            .into_iter()
            .map(|r| {
                r.expand(TILE as f32, TILE as f32)
                    .scale(from_track)
                    .clamp_to(self.width, self.height)
            })
            .filter(|r| r.area() > 0.0)
            .collect::<Vec<_>>();
        let mut rois = merge_overlapping(rois);
        if coverage(&rois, &changed, self.to_track) > 0.55 {
            rois = vec![Rect::new(0.0, 0.0, self.width as f32, self.height as f32)];
        }
        stats.track += started.elapsed();
        let (rgb, pending, fine) = if rois.is_empty() {
            (None, None, None)
        } else {
            let rgb_started = Instant::now();
            let rgb = frames.rgb_regions(&frame.video, &rois)?;
            stats.rgb += rgb_started.elapsed();
            if let Some(starter) = starter {
                let detect_started = Instant::now();
                let pending = starter.begin(&rgb.0, &rois, scale)?;
                let fine = if self.switches.finepass && scale < self.det_scale {
                    Some(starter.begin(&rgb.0, &rois, self.det_scale)?)
                } else {
                    None
                };
                stats.detect += detect_started.elapsed();
                (Some(rgb), Some(pending), fine)
            } else {
                (Some(rgb), None, None)
            }
        };
        Ok(Prepared {
            time,
            video: frame.video,
            luma,
            previous_luma,
            changed,
            duplicate: false,
            rois,
            rgb,
            pending,
            fine,
        })
    }
}

pub struct Scan {
    segment: u32,
    width: u32,
    height: u32,
    to_track: f32,
    det_scale: f32,
    /// Heights of the lines detected lately, which set the detector scale.
    heights: VecDeque<f32>,
    switches: Switches,
    /// Sensitive strings found so far, and per reading how many of them it
    /// was checked against and what they matched there.
    known: Vec<(RedactCategory, Vec<char>)>,
    by_known: HashMap<u32, (usize, Vec<Finding>)>,
    readings: Vec<Reading>,
    cache: ReadCache,
    identities: Vec<Identity>,
    live: Vec<Live>,
    faces: Option<crate::face::Tracks>,
    pub frame_count: u64,
    pub fps_estimate: f64,
    pub first_time: Option<f64>,
    pub last_time: f64,
    /// When the segment's last frame stops showing (its duration), if known.
    pub end_time: Option<f64>,
    /// Every frame's time, in order: a frame shows until the next one.
    frame_times: Vec<f64>,
}

impl Scan {
    pub fn new(segment: u32, width: u32, height: u32, track_width: u32) -> Self {
        Self {
            segment,
            width,
            height,
            to_track: track_width as f32 / width as f32,
            det_scale: (2048.0 / width.max(height) as f32).min(1.0),
            heights: VecDeque::new(),
            switches: Switches::from_env(),
            known: Vec::new(),
            by_known: HashMap::new(),
            readings: Vec::new(),
            cache: ReadCache::default(),
            identities: Vec::new(),
            live: Vec::new(),
            faces: None,
            frame_count: 0,
            fps_estimate: 30.0,
            first_time: None,
            last_time: 0.0,
            end_time: None,
            frame_times: Vec::new(),
        }
    }

    /// The part of the analysis that runs on the thread preparing frames.
    pub fn prep(&self) -> Prep {
        Prep {
            width: self.width,
            height: self.height,
            to_track: self.to_track,
            det_scale: self.det_scale,
            switches: self.switches,
            previous: None,
            previous_luma: None,
        }
    }

    /// Counts a [`Prep::prepare`]d frame, in frame order, before it is
    /// finished.
    pub fn receive(&mut self, time: f64) {
        if let Some(first) = self.first_time {
            if self.frame_count >= 1 {
                self.fps_estimate =
                    (self.frame_count as f64 / (time - first).max(1e-3)).clamp(1.0, 240.0);
            }
        } else {
            self.first_time = Some(time);
        }
        self.last_time = time;
        self.frame_times.push(time);
        self.frame_count += 1;
    }

    /// Completes a [`Prep::prepare`]d frame, in frame order: follows the
    /// lines, detects what else changed, reads, classifies.
    pub fn finish(
        &mut self,
        model: &mut Models,
        frames: &mut Convert,
        prepared: Prepared,
        stats: &mut Stats,
    ) -> anyhow::Result<()> {
        let Prepared {
            time,
            video,
            luma,
            previous_luma,
            changed,
            duplicate,
            rois: prepared_rois,
            mut rgb,
            pending,
            fine,
        } = prepared;
        if let Some(detector) = &mut model.faces {
            let started = Instant::now();
            let faces = self
                .faces
                .get_or_insert_with(|| crate::face::Tracks::new(self.segment, self.to_track));
            let flow = previous_luma
                .as_deref()
                .filter(|_| !changed.is_empty())
                .map(|last| Flow::between(last, &luma, &changed, self.to_track));
            let found = match &mut rgb {
                Some((rgb, partial)) => {
                    let rois = faces.whole_faces(&prepared_rois, &changed, rgb);
                    if *partial {
                        frames::fill_rgb(&video, rgb, &rois);
                    }
                    detector.detect(rgb, &rois, flow.as_ref().is_none_or(Flow::brings_new))?
                }
                None => Vec::new(),
            };
            faces.update(time, &luma, flow, found);
            if let Some((rgb, partial)) = &mut rgb {
                faces.outline(time, rgb, |rgb, part| {
                    if *partial {
                        frames::fill_rgb(&video, rgb, &[part]);
                    }
                });
            }
            stats.faces += started.elapsed();
        }
        let Some(model) = &mut model.text else {
            return Ok(());
        };
        if duplicate {
            self.extend_runs(time);
            return Ok(());
        }
        let started = Instant::now();
        for live in &mut self.live {
            let track_rect = live.rect.scale(self.to_track);
            if !changed.intersects(track_rect.expand(2.0, 2.0)) {
                live.state = LineState::Same;
                continue;
            }
            live.state = LineState::Touched;
            let Some(previous_luma) = previous_luma.as_deref() else {
                continue;
            };
            if line_unchanged(previous_luma, &luma, live.rect) {
                live.state = LineState::Same;
            }
        }
        stats.track += started.elapsed();

        stats.track += started.elapsed();

        let full = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        let extra = merge_overlapping(
            self.live
                .iter()
                .filter(|l| l.state == LineState::Touched)
                .map(|l| {
                    l.rect
                        .expand(l.rect.h, l.rect.h * 0.5)
                        .clamp_to(self.width, self.height)
                })
                .filter(|r| {
                    r.area() > 0.0
                        && !prepared_rois
                            .iter()
                            .any(|roi| roi.intersection(r) >= 0.95 * r.area())
                })
                .collect(),
        );
        let rois = prepared_rois
            .iter()
            .chain(&extra)
            .copied()
            .collect::<Vec<_>>();

        let mut claimed = vec![false; self.live.len()];
        let mut read_now = Vec::new();
        if !rois.is_empty() {
            let rgb_started = Instant::now();
            let (mut rgb, partial) = match rgb {
                Some(rgb) => rgb,
                None => frames.rgb_regions(&video, &extra)?,
            };
            if partial && !extra.is_empty() {
                frames::fill_rgb(&video, &mut rgb, &extra);
            }
            stats.rgb += rgb_started.elapsed();
            let scale = self.detect_scale();
            let detect_started = Instant::now();
            let mut found = match pending {
                Some(pending) => model.detect_end(pending)?,
                None => Vec::new(),
            };
            if !extra.is_empty() {
                found.extend(model.detect_all(&rgb, &extra, scale)?);
            }
            let mut lines: Vec<Rect> = Vec::new();
            let mut cut = Vec::new();
            for (roi, found) in rois.iter().zip(found) {
                stats.det_pixels += f64::from(roi.area() * scale * scale);
                for line in found {
                    let r = line.rect;
                    if (r.x - roi.x < 3.0 && roi.x > 0.5)
                        || (roi.right() - r.right() < 3.0 && roi.right() < full.w - 0.5)
                    {
                        cut.push(r);
                    }
                    if !lines.iter().any(|other| other.iou(&r) > 0.6) {
                        lines.push(r);
                    }
                }
            }
            // A line running out of its region (text typed or uncovered a
            // few characters at a time) is detected again along its row, so
            // it is read whole and keeps one identity.
            if self.switches.strips && !cut.is_empty() {
                let strips = merge_overlapping(
                    cut.iter()
                        .map(|l| {
                            let reach = l.h * STRIP_REACH;
                            Rect::new(l.x - reach, l.y - l.h * 0.5, l.w + 2.0 * reach, l.h * 2.0)
                                .clamp_to(self.width, self.height)
                        })
                        .collect(),
                );
                if partial {
                    frames::fill_rgb(&video, &mut rgb, &strips);
                }
                let found = model.detect_all(&rgb, &strips, scale)?;
                for (strip, found) in strips.iter().zip(found) {
                    stats.det_pixels += f64::from(strip.area() * scale * scale);
                    for line in found {
                        let r = line.rect;
                        lines.retain(|other| other.intersection(&r) < 0.8 * other.area());
                        if !lines.iter().any(|other| other.iou(&r) > 0.6) {
                            lines.push(r);
                        }
                    }
                }
            }
            // Text too small for the lowered scale is found at the frame's
            // scale, so it is never missed and its height brings the scale
            // back up.
            if let Some(fine) = fine {
                let mut found = model.detect_end(fine)?;
                if !extra.is_empty() {
                    found.extend(model.detect_all(&rgb, &extra, self.det_scale)?);
                }
                for (roi, found) in rois.iter().zip(found) {
                    stats.det_pixels += f64::from(roi.area() * self.det_scale * self.det_scale);
                    lines = add_unseen_lines(lines, found.into_iter().map(|line| line.rect));
                }
            }
            stats.detect += detect_started.elapsed();
            stats.detections += 1;

            for line in &lines {
                self.heights.push_back(line.h);
            }
            while self.heights.len() > HEIGHT_SAMPLES {
                self.heights.pop_front();
            }
            if self.switches.rowmerge {
                lines = merge_row_boxes(lines);
            }
            let mut targets: Vec<(Rect, Option<usize>)> = Vec::new();
            for line in lines {
                let best = self
                    .live
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !claimed[*index])
                    .map(|(index, live)| (index, overlap(&live.rect, &line)))
                    .filter(|(_, score)| *score > 0.3)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(index, _)| index);
                match best {
                    Some(index) if self.live[index].state == LineState::Touched => {
                        claimed[index] = true;
                        targets.push((line, Some(index)));
                    }
                    Some(index) => {
                        let known = self.live[index].rect;
                        // A line that reaches past either end of its known box,
                        // by more than about half a character, has text added
                        // there (typed at its end) even if its old box did
                        // not change.
                        let grew = line.right() > known.right() + known.h * 0.4
                            || line.x < known.x - known.h * 0.4;
                        if grew {
                            claimed[index] = true;
                            targets.push((line, Some(index)));
                        }
                    }
                    None => targets.push((line, None)),
                }
            }

            if partial {
                let rgb_started = Instant::now();
                let boxes = targets.iter().map(|(rect, _)| *rect).collect::<Vec<_>>();
                frames::fill_rgb(&video, &mut rgb, &boxes);
                stats.rgb += rgb_started.elapsed();
            }
            let recognize_started = Instant::now();
            let thumbs = targets
                .iter()
                .map(|(rect, _)| thumbnail(&luma, *rect))
                .collect::<Vec<_>>();
            let mut readings = vec![None; targets.len()];
            if self.switches.cache {
                for (slot, thumb) in readings.iter_mut().zip(&thumbs) {
                    if let Some(thumb) = thumb {
                        *slot = self.cache.find(thumb);
                    }
                }
            }
            let unread = readings
                .iter()
                .zip(&targets)
                .filter(|(reading, _)| reading.is_none())
                .map(|(_, (rect, _))| *rect)
                .collect::<Vec<_>>();
            stats.lines += targets.len() as u64;
            stats.reused += (targets.len() - unread.len()) as u64;
            let mut fresh = if unread.is_empty() {
                Vec::new()
            } else {
                model.recognize(&rgb, &unread)?
            }
            .into_iter();
            for ((slot, thumb), &(rect, target)) in readings.iter_mut().zip(thumbs).zip(&targets) {
                if slot.is_some() {
                    continue;
                }
                let read = fresh.next().unwrap_or_default();
                let width = rect.w.max(1.0);
                let index = self.readings.len() as u32;
                let mut own = if self.switches.alternatives {
                    classify_line_with_alternatives(&read.text, &read.alternatives)
                } else {
                    classify_line(&read.text)
                };
                let earlier =
                    target.map(|live| &self.identities[self.live[live].identity].categories);
                if crate::reread::worth_rereading(&read, &own, earlier) {
                    stats.rereads += 1;
                    let crop = crate::reread::crop_rect(&rgb, rect);
                    if partial {
                        frames::fill_rgb(&video, &mut rgb, &[crop]);
                    }
                    let enhance_started = Instant::now();
                    let upscaled = crate::reread::upscaled_crop(&rgb, rect);
                    stats.enhance += enhance_started.elapsed();
                    if let Some((image, inside)) = upscaled {
                        let reread_started = Instant::now();
                        let again = model
                            .recognize(&image, &[inside])?
                            .into_iter()
                            .next()
                            .unwrap_or_default();
                        stats.reread_recognize += reread_started.elapsed();
                        let decision = crate::reread::decide(
                            &read,
                            own,
                            &crate::reread::to_frame(again, crop),
                        );
                        stats.reread_added += decision.added as u64;
                        stats.reread_vetoed += decision.vetoed as u64;
                        own = decision.own;
                    }
                }
                self.readings.push(Reading {
                    own,
                    spans: read
                        .spans
                        .iter()
                        .map(|(a, b)| ((a - rect.x) / width, (b - rect.x) / width))
                        .collect(),
                    text: read.text,
                    cut_left: rect.x <= EDGE,
                    cut_right: rect.right() >= self.width as f32 - EDGE,
                    confidence: read.confidence,
                });
                if let Some(thumb) = thumb {
                    self.cache.insert(thumb, index);
                }
                *slot = Some(index);
            }
            stats.recognize += recognize_started.elapsed();

            for ((rect, target), reading) in targets.into_iter().zip(readings) {
                let reading = reading.unwrap_or_default();
                match target {
                    Some(index) => {
                        // The page changed under the line (a navigation, a
                        // tab title, a reused row): its new text starts a line
                        // of its own, so nothing found in the old text is
                        // carried onto it.
                        if self.is_other_text(self.live[index].identity, reading) {
                            self.identities.push(Identity::default());
                            self.live[index].identity = self.identities.len() - 1;
                        }
                        let live = &mut self.live[index];
                        live.rect = rect;
                        live.reading = reading;
                        read_now.push(index);
                    }
                    None => {
                        self.identities.push(Identity::default());
                        self.live.push(Live {
                            identity: self.identities.len() - 1,
                            rect,
                            reading,
                            state: LineState::Touched,
                        });
                        claimed.push(true);
                        read_now.push(self.live.len() - 1);
                    }
                }
            }
        }

        if !read_now.is_empty() {
            let classify_started = Instant::now();
            self.classify_around(&read_now);
            stats.classify += classify_started.elapsed();
        }

        let mut index = 0;
        self.live.retain(|live| {
            let was_claimed = claimed.get(index).copied().unwrap_or(true);
            index += 1;
            live.state != LineState::Touched || was_claimed
        });
        self.extend_runs(time);
        Ok(())
    }

    /// Whether `new`, a confident read, shows other text on a line that was
    /// sensitive only as an address: it has no "@", is not a piece of the
    /// address (typed, deleted, scrolled in or half behind a window) and is
    /// not the line as read with the address cut short inside it (deleted
    /// from its end behind a label, four characters of it left, the caret
    /// at its end possibly read as one more character). Lines
    /// sensitive in any other category keep their identity, since names,
    /// numbers and places are often read differently while they move.
    fn is_other_text(&self, identity: usize, new: u32) -> bool {
        let read = &self.readings[new as usize];
        if read.confidence < NEW_TEXT_CONFIDENCE
            || read.text.chars().count() < NEW_TEXT_MIN_CHARS
            || read.text.contains('@')
        {
            return false;
        }
        let plain = |text: &str| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let new_plain = plain(&read.text);
        let mut addresses = 0;
        for (&reading, findings) in &self.identities[identity].findings {
            let text = self.readings[reading as usize]
                .text
                .chars()
                .collect::<Vec<_>>();
            for finding in findings {
                if finding.category != RedactCategory::Email {
                    return false;
                }
                let end = finding.end.min(text.len());
                if finding.start >= end {
                    continue;
                }
                let address = plain(&text[finding.start..end].iter().collect::<String>());
                if address.contains(&new_plain) || new_plain.contains(&address) {
                    return false;
                }
                let before = plain(&text[..finding.start].iter().collect::<String>());
                let line = format!("{before}{address}");
                let cut_short = |piece: &str| {
                    piece.chars().count() >= before.chars().count() + NEW_TEXT_MIN_CHARS
                        && line.starts_with(piece)
                };
                let mut caret = new_plain.chars();
                caret.next_back();
                if cut_short(&new_plain) || cut_short(caret.as_str()) {
                    return false;
                }
                addresses += 1;
            }
        }
        addresses > 0
    }

    /// Classifies the lines just read together with the lines around them, so
    /// a label on one line marks the value on another, and records each
    /// line's findings against its current reading.
    fn classify_around(&mut self, read_now: &[usize]) {
        let near = (0..self.live.len())
            .filter(|&index| {
                read_now.iter().any(|&read| {
                    let anchor = self.live[read].rect;
                    let reach = anchor.expand(anchor.h * 12.0, anchor.h * 4.0);
                    self.live[index].rect.intersection(&reach) > 0.0
                })
            })
            .collect::<Vec<_>>();
        let (w, h) = (self.width as f32, self.height as f32);
        let contexts = near
            .iter()
            .map(|&index| {
                let live = &self.live[index];
                LineContext {
                    text: self.readings[live.reading as usize].text.as_str(),
                    x: live.rect.x / w,
                    y: live.rect.y / h,
                    w: live.rect.w / w,
                    h: live.rect.h / h,
                }
            })
            .collect::<Vec<_>>();
        let own = near
            .iter()
            .map(|&index| self.readings[self.live[index].reading as usize].own.clone())
            .collect::<Vec<_>>();
        if self.switches.strict > 0 {
            let joins = crate::classify::strict_email_joins(&contexts);
            for (&index, joined) in near.iter().zip(joins) {
                if joined.is_empty() {
                    continue;
                }
                let live = &self.live[index];
                let entry = self.identities[live.identity]
                    .strict_joins
                    .entry(live.reading)
                    .or_default();
                for finding in joined {
                    if !entry.contains(&finding) {
                        entry.push(finding);
                    }
                }
            }
        }
        let found = classify_frame_with(&contexts, own.clone());
        for (position, (&index, findings)) in near.iter().zip(found).enumerate() {
            if findings.is_empty() {
                continue;
            }
            let live = &self.live[index];
            let text = self.readings[live.reading as usize]
                .text
                .chars()
                .collect::<Vec<_>>();
            let identity = &mut self.identities[live.identity];
            let entry = identity.findings.entry(live.reading).or_default();
            for finding in findings {
                let spreads = finding.category != RedactCategory::Card
                    || crate::classify::spreads_card(&contexts[position], &own[position], &finding);
                if spreads && finding.end <= text.len() {
                    record_known(
                        &mut self.known,
                        finding.category,
                        &text[finding.start..finding.end],
                    );
                }
                if !entry.contains(&finding) {
                    identity.categories.insert(finding.category);
                    entry.push(finding);
                }
            }
        }
    }

    /// Matches every reading against the sensitive strings found since it
    /// was last checked: a reading sharing a long enough run of characters
    /// with one (the part of a key still in view after a page jumped, the
    /// same address in another pane) is sensitive there too, whichever line
    /// it belongs to and whenever it was read.
    fn refresh_known(&mut self) {
        if !self.switches.known {
            return;
        }
        for (index, reading) in self.readings.iter().enumerate() {
            let entry = self.by_known.entry(index as u32).or_default();
            if entry.0 == self.known.len() {
                continue;
            }
            let text = reading.text.chars().collect::<Vec<_>>();
            for (category, known) in &self.known[entry.0..] {
                let span = if *category == RedactCategory::Name {
                    whole_words(&text, known)
                } else {
                    shared_span(&text, known)
                        .filter(|&(start, end)| {
                            *category != RedactCategory::Email || text[start..end].contains(&'@')
                        })
                        .or_else(|| edge_span(&text, known, reading.cut_left, reading.cut_right))
                };
                if let Some((start, end)) = span
                    && !entry.1.iter().any(|f: &Finding| {
                        f.category == *category && f.start <= start && f.end >= end
                    })
                {
                    entry.1.push(Finding {
                        category: *category,
                        start,
                        end,
                    });
                }
            }
            entry.0 = self.known.len();
        }
    }

    fn findings_of<'a>(
        &'a self,
        identity: &'a Identity,
        reading: u32,
    ) -> impl Iterator<Item = &'a Finding> {
        identity
            .findings
            .get(&reading)
            .into_iter()
            .flatten()
            .chain(self.by_known.get(&reading).into_iter().flat_map(|(_, f)| f))
    }

    fn extend_runs(&mut self, time: f64) {
        for live in &self.live {
            let identity = &mut self.identities[live.identity];
            match identity.runs.last_mut() {
                Some(run) if run.rect == live.rect && run.reading == live.reading => {
                    run.t1 = time;
                }
                _ => identity.runs.push(Run {
                    t0: time,
                    t1: time,
                    rect: live.rect,
                    reading: live.reading,
                }),
            }
        }
    }

    /// The phone findings on `identity`'s reads, as (reading, start, end),
    /// that the line's other reads contradict: a brief read (a line read
    /// mid-scroll or as it leaves) that is not a phone by its own shape, over
    /// characters the line shows for much longer as a valid IPv4 address.
    fn phones_read_over_addresses(
        &self,
        identity: &Identity,
        frame: f64,
    ) -> HashSet<(u32, usize, usize)> {
        let mut shown = HashMap::<u32, f64>::new();
        for run in &identity.runs {
            *shown.entry(run.reading).or_default() += run.t1 - run.t0 + frame;
        }
        let readings = shown.keys().copied().collect::<Vec<_>>();
        let span_of = |reading: u32, f: &Finding| {
            let spans = &self.readings[reading as usize].spans;
            let end = f.end.min(spans.len());
            (end > f.start).then(|| (spans[f.start].0, spans[end - 1].1))
        };
        let text_of = |reading: u32, f: &Finding| {
            self.readings[reading as usize]
                .text
                .chars()
                .skip(f.start)
                .take(f.end.saturating_sub(f.start))
                .collect::<String>()
        };
        let mut addresses = Vec::new();
        for &reading in &readings {
            for f in self.findings_of(identity, reading) {
                if f.category == RedactCategory::Ip
                    && crate::classify::valid_ipv4(&text_of(reading, f))
                    && let Some(span) = span_of(reading, f)
                {
                    addresses.push((reading, span));
                }
            }
        }
        let mut dropped = HashSet::new();
        if addresses.is_empty() {
            return dropped;
        }
        // A line its own reads show as a phone by its shape keeps every phone
        // read: a weaker read of it is the same number read worse.
        let strong = readings.iter().any(|&reading| {
            self.readings[reading as usize].own.iter().any(|f| {
                f.category == RedactCategory::Phone
                    && crate::classify::strong_phone(&text_of(reading, f))
            })
        });
        if strong {
            return dropped;
        }
        let mut weak = Vec::new();
        for &reading in &readings {
            for f in self.findings_of(identity, reading) {
                if f.category == RedactCategory::Phone
                    && !crate::classify::strong_phone(&text_of(reading, f))
                    && crate::classify::looks_like_dotted_address(&text_of(reading, f))
                    && let Some(span) = span_of(reading, f)
                {
                    weak.push((reading, *f, span));
                }
            }
        }
        let over = |(a, b): (f32, f32), (c, d): (f32, f32)| {
            b.min(d) - a.max(c) >= (b - a).max(f32::EPSILON) * 0.6
        };
        for &(reading, f, span) in &weak {
            let phone_time = weak
                .iter()
                .filter(|&&(_, _, other)| over(span, other))
                .map(|&(r, _, _)| r)
                .collect::<HashSet<_>>()
                .iter()
                .map(|r| shown[r])
                .sum::<f64>();
            let address_time = addresses
                .iter()
                .filter(|&&(r, other)| r != reading && over(span, other))
                .map(|&(r, _)| r)
                .collect::<HashSet<_>>()
                .iter()
                .map(|r| shown[r])
                .sum::<f64>();
            if phone_time <= MISREAD_MAX && address_time >= ADDRESS_MIN {
                dropped.insert((reading, f.start, f.end));
            }
        }
        dropped
    }

    /// Where `category` is hidden on `run`: the sensitive spans of its
    /// reading padded by about a character, or the whole line when this
    /// reading of a sensitive line shows no span of its own (typing,
    /// scrolled half into view, behind another window).
    fn mask_rect(
        &self,
        identity: &Identity,
        run: &Run,
        category: RedactCategory,
        dropped: &HashSet<(u32, usize, usize)>,
    ) -> Option<Rect> {
        let r = run.rect;
        let reading = &self.readings[run.reading as usize];
        let len = reading.spans.len();
        let own = self
            .findings_of(identity, run.reading)
            .filter(|f| f.category == category)
            .filter(|f| {
                f.category != RedactCategory::Phone
                    || !dropped.contains(&(run.reading, f.start, f.end))
            })
            .filter_map(|f| {
                let end = f.end.min(len);
                (end > f.start).then_some((f.start, end))
            })
            .collect::<Vec<_>>();
        if !own.is_empty() {
            return Some(self.span_rect(r, reading, &own));
        }
        self.switches
            .propagate
            .then(|| r.expand(r.h * 0.5, r.h * 0.15))
    }

    /// The box over character ranges of `reading` on line `r`, padded by
    /// about a character on both sides (within a pad of the line). A short
    /// line (a table cell, a list row) is covered whole.
    fn span_rect(&self, r: Rect, reading: &Reading, ranges: &[(usize, usize)]) -> Rect {
        let spans = &reading.spans;
        let mut x0 = f32::MAX;
        let mut x1 = f32::MIN;
        let mut chars = 0usize;
        for (start, end) in ranges {
            x0 = x0.min(spans[*start].0);
            x1 = x1.max(spans[end - 1].1);
            chars += end - start;
        }
        let left = r.x + x0 * r.w;
        let right = r.x + x1 * r.w;
        let pad = if self.switches.pad {
            ((right - left) / chars.max(1) as f32).max(r.h * 0.5)
        } else {
            0.0
        };
        let (left, right) = if reading.spans.len() <= SHORT_LINE {
            (r.x - pad, r.right() + pad)
        } else {
            (
                (left - pad).max(r.x - pad),
                (right + pad).min(r.right() + pad),
            )
        };
        Rect::new(left, r.y - r.h * 0.15, right - left, r.h * 1.3)
    }

    pub fn regions(&mut self) -> Vec<RedactionRegion> {
        self.refresh_known();
        let frame = 1.0 / self.fps_estimate.max(1.0);
        let (w, h) = (self.width as f32, self.height as f32);
        let mut regions = Vec::new();
        let mut owned = Vec::new();
        let strict_known = self.strict_known_values();
        let mut strict_seeds: Vec<(usize, u32)> = Vec::new();
        for identity in &self.identities {
            if self.switches.strict > 0 {
                for category in STRICT_CATEGORIES {
                    let before = regions.len();
                    let seed =
                        self.strict_regions(identity, category, frame, &strict_known, &mut regions);
                    strict_seeds.extend((before..regions.len()).map(|index| (index, seed)));
                }
                owned.resize(regions.len(), false);
            }
            let dropped = self.phones_read_over_addresses(identity, frame);
            let mut categories = identity
                .runs
                .iter()
                .map(|run| run.reading)
                .collect::<HashSet<_>>()
                .into_iter()
                .flat_map(|reading| {
                    self.findings_of(identity, reading)
                        .filter(|f| {
                            f.category != RedactCategory::Phone
                                || !dropped.contains(&(reading, f.start, f.end))
                        })
                        .map(|f| f.category)
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            if categories.is_empty() {
                continue;
            }
            categories.sort_by_key(|c| c.as_str());
            categories.dedup();
            if self.switches.strict > 0 {
                categories.retain(|c| !STRICT_CATEGORIES.contains(c));
            }
            for category in categories {
                let own = identity.runs.iter().any(|run| {
                    self.readings[run.reading as usize]
                        .own
                        .iter()
                        .any(|f| f.category == category)
                });
                let mut keys: Vec<RedactionKey> = Vec::new();
                let mut flush = |keys: &mut Vec<RedactionKey>| {
                    let (Some(first), Some(last)) = (keys.first().copied(), keys.last().copied())
                    else {
                        return;
                    };
                    owned.push(own);
                    let start = (first.t - frame).max(0.0);
                    let end = self.shown_until(last.t, frame);
                    regions.push(RedactionRegion {
                        id: region_id(self.segment, category, start, &first),
                        segment: self.segment,
                        category,
                        start,
                        end,
                        keys: simplify_keys(keys, 0.5 / w, 0.5 / h),
                        shape: None,
                    });
                    keys.clear();
                };
                let mut last_end: Option<f64> = None;
                for run in &identity.runs {
                    let Some(rect) = self.mask_rect(identity, run, category, &dropped) else {
                        flush(&mut keys);
                        last_end = None;
                        continue;
                    };
                    // A gap splits the region only when frames came without
                    // the line: a held frame (a still screen in a variable
                    // frame rate recording) keeps it.
                    if last_end.is_some_and(|end| {
                        run.t0 - end > frame * 1.5 && self.shown_until(end, frame) < run.t0 - 1e-6
                    }) {
                        flush(&mut keys);
                    }
                    let key = |t: f64| RedactionKey {
                        t,
                        x: rect.x / w,
                        y: rect.y / h,
                        w: rect.w / w,
                        h: rect.h / h,
                    };
                    keys.push(key(run.t0));
                    // The run's last frame shows until the next frame: the
                    // mask stays where it is until then.
                    let until = self.shown_until(run.t1, frame) - HOLD;
                    if until > run.t0 {
                        keys.push(key(until));
                    }
                    last_end = Some(run.t1);
                }
                flush(&mut keys);
            }
        }
        if self.switches.strict > 0 {
            self.strict_bridge(&mut regions, &strict_seeds);
        }
        debug_assert_eq!(owned.len(), regions.len());
        self.bridge_gaps(&mut regions, &owned, frame);
        regions.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut regions = join_same_masks(regions);
        if let Some(faces) = &self.faces {
            regions.extend(faces.regions(self.shown_until(self.last_time, frame), w, h));
            regions.sort_by(|a, b| a.start.total_cmp(&b.start));
        }
        let mut seen = std::collections::HashSet::new();
        for region in &mut regions {
            let mut id = region.id.clone();
            let mut n = 1;
            while !seen.insert(id.clone()) {
                n += 1;
                id = format!("{}-{n}", region.id);
            }
            region.id = id;
        }
        regions
    }

    /// The detector's scale: the frame's (at most 2048 px on its long side),
    /// lowered while most text on screen is large, so a line reaches the
    /// detector at about [`TEXT_HEIGHT`] px and large text is found whole.
    /// The regions are then also detected at the frame's scale for small
    /// text.
    pub fn detect_scale(&self) -> f32 {
        if self.heights.len() < HEIGHT_SAMPLES / 10 {
            return self.det_scale;
        }
        let mut heights = self.heights.iter().copied().collect::<Vec<_>>();
        heights.sort_by(f32::total_cmp);
        let small = heights[heights.len() / 4].max(1.0);
        (TEXT_HEIGHT / small)
            .min(self.det_scale)
            .max(MIN_DETECT_SCALE.min(self.det_scale))
    }

    /// The character ranges of `category` hit on `reading` under `strict`:
    /// the read's own findings, emails joined across a wrap, and (with
    /// `strict_known`) whole known values.
    fn strict_hits(
        &self,
        identity: &Identity,
        reading: u32,
        category: RedactCategory,
        known: &[(RedactCategory, Vec<char>)],
    ) -> Vec<(usize, usize)> {
        let read = &self.readings[reading as usize];
        let len = read.spans.len();
        let mut ranges = read
            .own
            .iter()
            .chain(identity.strict_joins.get(&reading).into_iter().flatten())
            .filter(|f| f.category == category)
            .filter_map(|f| {
                let end = f.end.min(len);
                (end > f.start).then_some((f.start, end))
            })
            .collect::<Vec<_>>();
        if self.switches.strict_known {
            let text = read.text.chars().collect::<Vec<_>>();
            for (known_category, value) in known {
                if *known_category == category
                    && let Some((start, end)) = whole_words(&text, value)
                    && end <= len
                {
                    ranges.push((start, end));
                }
            }
        }
        ranges
    }

    /// The exact values (lower case) of every strict hit, for `strict_known`.
    fn strict_known_values(&self) -> Vec<(RedactCategory, Vec<char>)> {
        let mut values: Vec<(RedactCategory, Vec<char>)> = Vec::new();
        if self.switches.strict == 0 || !self.switches.strict_known {
            return values;
        }
        for identity in &self.identities {
            for run in &identity.runs {
                for category in STRICT_CATEGORIES {
                    let text = self.readings[run.reading as usize]
                        .text
                        .chars()
                        .collect::<Vec<_>>();
                    for (start, end) in self.strict_hits(identity, run.reading, category, &[]) {
                        if end > text.len() || end - start < KNOWN_MIN_LEN {
                            continue;
                        }
                        let value = text[start..end]
                            .iter()
                            .flat_map(|c| c.to_lowercase())
                            .collect::<Vec<_>>();
                        if !values.iter().any(|(c, v)| *c == category && *v == value) {
                            values.push((category, value));
                        }
                    }
                }
            }
        }
        values
    }

    /// Regions of a default category under `strict`: hit runs, and later runs
    /// of the line within [`Switches::strict`] frames whose read is close to
    /// the hit read, at the hit box moved with the line.
    fn strict_regions(
        &self,
        identity: &Identity,
        category: RedactCategory,
        frame: f64,
        known: &[(RedactCategory, Vec<char>)],
        regions: &mut Vec<RedactionRegion>,
    ) -> u32 {
        let (w, h) = (self.width as f32, self.height as f32);
        let mut keys: Vec<RedactionKey> = Vec::new();
        let mut seed_reading = u32::MAX;
        // Whether the region being built has a hit from its line's own read,
        // a hit from a wrapped-line join, and a piece of a value typed in.
        let made = std::cell::Cell::new((false, false, false));
        let flush = |keys: &mut Vec<RedactionKey>, regions: &mut Vec<RedactionRegion>| {
            let (own, joined, coming) = made.replace((false, false, false));
            let (Some(first), Some(last)) = (keys.first().copied(), keys.last().copied()) else {
                return;
            };
            // A hold alone, left over once the hit it held has ended, is not
            // enough: a region needs a read of the value, a whole address
            // joined across a wrap, or a piece of one being typed.
            if !own && !joined && !coming {
                keys.clear();
                return;
            }
            let start = (first.t - frame).max(0.0);
            let end = self.shown_until(last.t, frame);
            regions.push(RedactionRegion {
                id: region_id(self.segment, category, start, &first),
                segment: self.segment,
                category,
                start,
                end,
                keys: simplify_keys(keys, 0.5 / w, 0.5 / h),
                shape: None,
            });
            keys.clear();
        };
        // (mask box, line box, hit reading, last time the hold may cover)
        let mut hold: Option<(Rect, Rect, u32, f64)> = None;
        let mut last_end: Option<f64> = None;
        let plain = |text: &str| {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let hit_values = identity
            .runs
            .iter()
            .map(|run| {
                let text = self.readings[run.reading as usize]
                    .text
                    .chars()
                    .collect::<Vec<_>>();
                self.strict_hits(identity, run.reading, category, known)
                    .into_iter()
                    .filter(|&(_, end)| end <= text.len())
                    .map(|(start, end)| plain(&text[start..end].iter().collect::<String>()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        // The hold run backwards: runs of the line just before a hit that read
        // close to it (the value was there, misread, before it was read)
        // carry the hit's mask, moved and sized with the line.
        // A line that showed the value keeps its mask for its whole life:
        // the nearest hit's mask, moved and sized with the line.
        let hit_masks = identity
            .runs
            .iter()
            .filter_map(|run| {
                let ranges = self.strict_hits(identity, run.reading, category, known);
                (!ranges.is_empty()).then(|| {
                    let reading = &self.readings[run.reading as usize];
                    (
                        run.t0,
                        self.span_rect(run.rect, reading, &ranges),
                        run.rect,
                        run.reading,
                    )
                })
            })
            .collect::<Vec<_>>();
        // Runs follow the frames, so the hits are in time order: the nearest
        // is one of the two either side of `t`, the earlier on a tie.
        let nearest_hit = |t: f64| {
            let next = hit_masks.partition_point(|hit| hit.0 < t);
            let earlier = next.checked_sub(1).map(|index| hit_masks[index]);
            match (earlier, hit_masks.get(next).copied()) {
                (Some(a), Some(b)) => Some(if (b.0 - t).abs() < (a.0 - t).abs() {
                    b
                } else {
                    a
                }),
                (a, b) => a.or(b),
            }
        };
        let mut before: Vec<Option<Rect>> = vec![None; identity.runs.len()];
        let mut ahead: Option<(Rect, Rect, u32, f64)> = None;
        for (run_index, run) in identity.runs.iter().enumerate().rev() {
            let reading = &self.readings[run.reading as usize];
            let ranges = self.strict_hits(identity, run.reading, category, known);
            if !ranges.is_empty() {
                let rect = self.span_rect(run.rect, reading, &ranges);
                let limit = self.nth_frame_before(run.t0, self.switches.strict);
                ahead = Some((rect, run.rect, run.reading, limit));
            } else if let Some((mask, line, seed, limit)) = ahead
                && run.t1 >= limit - 1e-6
                && similar_reads(&self.readings[seed as usize].text, &reading.text)
            {
                before[run_index] = Some(held_rect(mask, line, run.rect));
                let limit = self.nth_frame_before(run.t0, self.switches.strict);
                ahead = Some((mask, line, seed, limit));
            } else if run.t1 < ahead.map_or(f64::MAX, |held| held.3) {
                ahead = None;
            }
        }
        for (run_index, run) in identity.runs.iter().enumerate() {
            let reading = &self.readings[run.reading as usize];
            let ranges = self.strict_hits(identity, run.reading, category, known);
            let piece_of_coming = if ranges.is_empty() && !reading.spans.is_empty() {
                let coming = identity.runs[run_index + 1..]
                    .iter()
                    .zip(&hit_values[run_index + 1..])
                    .take_while(|(later, _)| {
                        later.t0 <= self.nth_frame_after(run.t1, self.switches.strict) + 1e-6
                    })
                    .flat_map(|(_, values)| values.iter().map(String::as_str))
                    .collect::<Vec<_>>();
                typed_piece(&reading.text, reading.spans.len(), &coming)
            } else {
                None
            };
            let mut hit = (false, false, false);
            let (rect, t1) = if let Some(piece) = piece_of_coming {
                hit.2 = true;
                (self.span_rect(run.rect, reading, &[piece]), run.t1)
            } else if !ranges.is_empty() {
                let len = reading.spans.len();
                let own = ranges.iter().any(|&(start, end)| {
                    reading.own.iter().any(|f| {
                        f.category == category && f.start == start && f.end.min(len) == end
                    })
                });
                hit = (own, !own, false);
                let rect = self.span_rect(run.rect, reading, &ranges);
                let limit = self.nth_frame_after(run.t1, self.switches.strict);
                hold = Some((rect, run.rect, run.reading, limit));
                seed_reading = run.reading;
                (rect, run.t1)
            } else if let Some((mask, line, seed, limit)) = hold
                && run.t0 <= limit + 1e-6
                && similar_reads(&self.readings[seed as usize].text, &reading.text)
            {
                // The line is alive with a noisy read of the value: held for
                // the whole run, then for `strict` frames after it.
                hold = Some((
                    mask,
                    line,
                    seed,
                    self.nth_frame_after(run.t1, self.switches.strict),
                ));
                (held_rect(mask, line, run.rect), run.t1)
            } else if let Some(moved) = before[run_index] {
                hit.2 = true;
                (moved, run.t1)
            } else if let Some((_, mask, line, _)) = nearest_hit(run.t0) {
                hit.2 = true;
                (held_rect(mask, line, run.rect), run.t1)
            } else {
                if run.t0 > hold.map_or(f64::MIN, |held| held.3) {
                    hold = None;
                }
                flush(&mut keys, regions);
                last_end = None;
                continue;
            };
            if last_end.is_some_and(|end| {
                run.t0 - end > frame * 1.5 && self.shown_until(end, frame) < run.t0 - 1e-6
            }) {
                flush(&mut keys, regions);
            }
            let (own, joined, coming) = made.get();
            made.set((own || hit.0, joined || hit.1, coming || hit.2));
            let key = |t: f64| RedactionKey {
                t,
                x: rect.x / w,
                y: rect.y / h,
                w: rect.w / w,
                h: rect.h / h,
            };
            keys.push(key(run.t0));
            let until = self.shown_until(t1, frame) - HOLD;
            if until > run.t0 {
                keys.push(key(until));
            }
            last_end = Some(t1);
            if t1 < run.t1 {
                flush(&mut keys, regions);
                last_end = None;
            }
        }
        flush(&mut keys, regions);
        seed_reading
    }

    /// Under `strict`, holds a region's last box until the next strict region
    /// of its category at the same spot starts, across a gap of at most
    /// [`Switches::strict`] frames in which a line read close to the hit
    /// read stays at that spot.
    fn strict_bridge(&self, regions: &mut [RedactionRegion], seeds: &[(usize, u32)]) {
        let (w, h) = (self.width as f32, self.height as f32);
        let mut order = seeds
            .iter()
            .copied()
            .filter(|&(_, seed)| seed != u32::MAX)
            .collect::<Vec<_>>();
        order.sort_by(|a, b| regions[a.0].start.total_cmp(&regions[b.0].start));
        for (position, &(i, seed)) in order.iter().enumerate() {
            let end = regions[i].end;
            let Some(last) = regions[i].keys.last().copied() else {
                continue;
            };
            let limit = self.nth_frame_after(end, self.switches.strict);
            let next = order[position + 1..]
                .iter()
                .map(|&(j, _)| j)
                .take_while(|&j| regions[j].start <= limit + 1e-6)
                .find(|&j| {
                    let other = &regions[j];
                    other.category == regions[i].category
                        && other.start > end + 1e-6
                        && other
                            .keys
                            .first()
                            .is_some_and(|first| same_spot(&last, first))
                });
            let Some(j) = next else {
                continue;
            };
            let held = Rect::new(last.x * w, last.y * h, last.w * w, last.h * h);
            let seed_text = &self.readings[seed as usize].text;
            let gap_read_close = self.identities.iter().any(|identity| {
                identity.runs.iter().any(|run| {
                    run.t1 >= end - 1e-6
                        && run.t0 <= regions[j].start + 1e-6
                        && run.rect.intersection(&held) > 0.0
                        && similar_reads(seed_text, &self.readings[run.reading as usize].text)
                })
            });
            if gap_read_close {
                regions[i].end = regions[j].start;
            }
        }
    }

    /// Holds each `owned` region's last box until the next owned region of its
    /// category at the same spot starts, across a gap of at most
    /// [`BRIDGE_FRAMES`] frames.
    fn bridge_gaps(&self, regions: &mut [RedactionRegion], owned: &[bool], frame: f64) {
        let mut order = (0..regions.len()).filter(|&i| owned[i]).collect::<Vec<_>>();
        order.sort_by(|&a, &b| regions[a].start.total_cmp(&regions[b].start));
        let reach = frame * (BRIDGE_FRAMES as f64 + 2.0);
        for (position, &i) in order.iter().enumerate() {
            let end = regions[i].end;
            let Some(last) = regions[i].keys.last().copied() else {
                continue;
            };
            let next = order[position + 1..]
                .iter()
                .copied()
                .take_while(|&j| regions[j].start <= end + reach)
                .find(|&j| {
                    let other = &regions[j];
                    let Some(first) = other.keys.first() else {
                        return false;
                    };
                    other.category == regions[i].category
                        && other.start > end + 1e-6
                        && self.frames_between(end, other.start) <= BRIDGE_FRAMES
                        && same_spot(&last, first)
                });
            if let Some(j) = next {
                regions[i].end = regions[j].start;
            }
        }
    }

    /// How many frames came strictly between `from` and `to`.
    fn frames_between(&self, from: f64, to: f64) -> usize {
        let first = self
            .frame_times
            .partition_point(|&time| time <= from + 1e-6);
        let last = self.frame_times.partition_point(|&time| time < to - 1e-6);
        last.saturating_sub(first)
    }

    /// The time of the `n`th frame after `t` (or the segment's end).
    fn nth_frame_after(&self, t: f64, n: usize) -> f64 {
        let next = self.frame_times.partition_point(|&time| time <= t + 1e-6);
        match self.frame_times.get(next + n.saturating_sub(1)) {
            Some(&time) => time,
            None => self.end_time.unwrap_or(t + n as f64),
        }
    }

    /// The time of the `n`th frame before `t`, or the first frame's.
    fn nth_frame_before(&self, t: f64, n: usize) -> f64 {
        let at = self.frame_times.partition_point(|&time| time < t - 1e-6);
        match at.checked_sub(n.max(1)) {
            Some(index) => self.frame_times[index],
            None => self
                .frame_times
                .first()
                .copied()
                .unwrap_or(t - n as f64)
                .min(t),
        }
    }

    /// When the frame shown at `t` is replaced: the next frame's time, or the
    /// segment's end after its last frame.
    fn shown_until(&self, t: f64, frame: f64) -> f64 {
        let next = self.frame_times.partition_point(|&time| time <= t + 1e-6);
        match self.frame_times.get(next) {
            Some(&time) => time,
            None => self.end_time.filter(|&end| end > t).unwrap_or(t + frame),
        }
    }

    pub fn cache_entries(&self) -> usize {
        self.cache.entries.len()
    }
}

/// The categories `strict` applies to: the ones on by default.
const STRICT_CATEGORIES: [RedactCategory; 1] = [RedactCategory::Email];
/// How many frames `strict` holds an email mask after its line changes or
/// goes, and looks back for the value being typed.
const STRICT_HOLD_FRAMES: usize = 30;
/// How close a read must be to the hit read for `strict` to hold the mask.
const STRICT_SIMILAR: f32 = 0.6;

/// Whether two keys cover about the same spot: they share at least half of
/// the smaller box.
fn same_spot(a: &RedactionKey, b: &RedactionKey) -> bool {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    let smaller = (a.w * a.h).min(b.w * b.h);
    w > 0.0 && h > 0.0 && smaller > 0.0 && w * h >= smaller * 0.5
}

/// A held `mask` (read on `line`) moved onto the line's box `now`. A line
/// drawn larger or smaller than when the value was read (the page zooms, even
/// a step at a time) carries the mask moved, and scaled with the line's height
/// and with its width, so its text stays covered whichever way it changed.
fn held_rect(mask: Rect, line: Rect, now: Rect) -> Rect {
    let held = Rect::new(
        mask.x + now.x - line.x,
        mask.y + now.y - line.y,
        mask.w,
        mask.h,
    );
    let scaled = |zoom: f32| {
        Rect::new(
            now.x + (mask.x - line.x) * zoom,
            now.y + (mask.y - line.y) * zoom,
            mask.w * zoom,
            mask.h * zoom,
        )
    };
    held.union(&scaled(now.h / line.h.max(1.0)))
        .union(&scaled(now.w / line.w.max(1.0)))
}

/// The characters of `text` (at most `len`) that are a piece of a value still
/// being typed, given the values read on the line soon after (`coming`,
/// lower case, no whitespace): the whole line when it sits inside one, else
/// the longest tail from a word start that one begins with, so a label in
/// front of the field does not stop it. Four characters at least.
fn typed_piece(text: &str, len: usize, coming: &[&str]) -> Option<(usize, usize)> {
    let longest = coming.iter().map(|value| value.len()).max()?;
    let chars = text.chars().collect::<Vec<_>>();
    // The line once without whitespace, lower case, with where each
    // character starts in it: every tail is a slice, and only tails no
    // longer than a value are compared, so a long line costs one pass.
    let mut plain = String::with_capacity(text.len());
    let mut at = Vec::with_capacity(chars.len());
    for c in &chars {
        at.push(plain.len());
        if !c.is_whitespace() {
            plain.extend(c.to_lowercase());
        }
    }
    if plain.len() <= longest
        && plain.chars().count() >= 4
        && coming.iter().any(|value| value.contains(plain.as_str()))
    {
        return Some((0, len));
    }
    let word_start = |start: usize| {
        let before = chars[start - 1];
        !chars[start].is_whitespace()
            && (before.is_whitespace() || !(before.is_alphanumeric() || "._%+'-@".contains(before)))
    };
    (1..chars.len().min(len))
        .filter(|&start| plain.len() - at[start] <= longest && word_start(start))
        .find(|&start| {
            let tail = &plain[at[start]..];
            tail.chars().count() >= 4 && coming.iter().any(|value| value.starts_with(tail))
        })
        .map(|start| (start, len))
}

/// Whether two reads of a line are the same text read with some noise:
/// normalised edit similarity of at least [`STRICT_SIMILAR`].
fn similar_reads(a: &str, b: &str) -> bool {
    let a = a.trim().chars().collect::<Vec<_>>();
    let b = b.trim().chars().collect::<Vec<_>>();
    let longest = a.len().max(b.len());
    if longest == 0 {
        return false;
    }
    let mut row = (0..=b.len()).collect::<Vec<_>>();
    for (i, ca) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let current = row[j + 1];
            row[j + 1] = if ca == cb {
                previous
            } else {
                1 + previous.min(row[j]).min(current)
            };
            previous = current;
        }
    }
    (longest - row[b.len()]) as f32 / longest as f32 >= STRICT_SIMILAR
}

/// Whether every 16 px column block of the line at `rect` is unchanged
/// from `previous`: the tile maps are too coarse to tell a line beside a
/// moving window's edge from one that changed, and a single typed character
/// fails its block.
fn line_unchanged(previous: &GrayImage, current: &GrayImage, rect: Rect) -> bool {
    let rect = rect.clamp_to(current.width, current.height);
    let (x0, y0) = (rect.x.round() as usize, rect.y.round() as usize);
    let (x1, y1) = (
        (rect.right().round() as usize).min(current.width as usize),
        (rect.bottom().round() as usize).min(current.height as usize),
    );
    if x1 <= x0 + 2 || y1 <= y0 + 2 {
        return false;
    }
    (x0..x1).step_by(LINE_BLOCK).all(|bx| {
        let area = (bx, y0, (bx + LINE_BLOCK).min(x1), y1);
        mean_difference(previous, current, area, (0, 0)) <= LINE_BLOCK_MEAN
    })
}

/// Share of the frame the regions cover (on the tile grid, overlaps once).
fn coverage(rois: &[Rect], map: &ChangeMap, to_track: f32) -> f32 {
    let mut grid = ChangeMap {
        cols: map.cols,
        rows: map.rows,
        bits: vec![false; map.bits.len()],
    };
    for roi in rois {
        grid.mark_rect(roi.scale(to_track));
    }
    grid.fraction()
}

/// The set tiles of `map` as rectangles (tracking pixels): runs along each
/// tile row, stacked with the runs below them that span about the same
/// columns. Unlike connected clusters, the L-shaped band a diagonally
/// dragged window uncovers stays two thin rectangles, not the window's
/// bounding box.
fn tile_blocks(map: &ChangeMap) -> Vec<Rect> {
    let mut blocks: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for ty in 0..map.rows {
        let mut next_open = Vec::new();
        let mut tx = 0;
        while tx < map.cols {
            if !map.bits[ty * map.cols + tx] {
                tx += 1;
                continue;
            }
            let x0 = tx;
            while tx < map.cols && map.bits[ty * map.cols + tx] {
                tx += 1;
            }
            let x1 = tx;
            let above = open.iter().copied().find(|&index| {
                let (bx0, bx1, _, _) = blocks[index];
                bx0.abs_diff(x0) <= 1 && bx1.abs_diff(x1) <= 1
            });
            match above {
                Some(index) => {
                    let block = &mut blocks[index];
                    block.0 = block.0.min(x0);
                    block.1 = block.1.max(x1);
                    block.3 = ty + 1;
                    open.retain(|&i| i != index);
                    next_open.push(index);
                }
                None => {
                    blocks.push((x0, x1, ty, ty + 1));
                    next_open.push(blocks.len() - 1);
                }
            }
        }
        open = next_open;
    }
    blocks
        .into_iter()
        .map(|(x0, x1, y0, y1)| {
            Rect::new(
                (x0 * TILE) as f32,
                (y0 * TILE) as f32,
                ((x1 - x0) * TILE) as f32,
                ((y1 - y0) * TILE) as f32,
            )
        })
        .collect()
}

/// Remembers a sensitive string for matching other readings: long strings
/// of the categories without shared boilerplate, names of two or more
/// words (matched as whole words), and the name an address's local part
/// spells ("jane_roe@" -> "jane roe").
fn record_known(
    known: &mut Vec<(RedactCategory, Vec<char>)>,
    category: RedactCategory,
    text: &[char],
) {
    let mut add = |category: RedactCategory, value: Vec<char>| {
        if !known.iter().any(|(c, k)| *c == category && *k == value) {
            known.push((category, value));
        }
    };
    let digits_are_dates = matches!(category, RedactCategory::Phone | RedactCategory::Card)
        && crate::classify::date_not_number(&text.iter().collect::<String>());
    if KNOWN_CATEGORIES.contains(&category) && text.len() >= KNOWN_MIN_LEN && !digits_are_dates {
        add(category, text.to_vec());
    }
    if category == RedactCategory::Name {
        let words = text.iter().collect::<String>();
        let words = words.split_whitespace().collect::<Vec<_>>();
        if words.len() >= 2
            && words
                .iter()
                .all(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2)
        {
            add(
                RedactCategory::Name,
                words.join(" ").to_lowercase().chars().collect(),
            );
        }
    }
    if category == RedactCategory::Email {
        let address = text.iter().collect::<String>();
        let local = address.split('@').next().unwrap_or("");
        let parts = local
            .split(['.', '_', '-', '+'])
            .map(|part| part.trim_end_matches(|c: char| c.is_ascii_digit()))
            .collect::<Vec<_>>();
        if parts.len() == 2
            && parts
                .iter()
                .all(|p| p.len() >= 3 && p.chars().all(|c| c.is_alphabetic()))
        {
            add(
                RedactCategory::Name,
                parts.join(" ").to_lowercase().chars().collect(),
            );
        }
    }
}

/// Where the words of `known` (lower case) appear in `text` as whole words,
/// ignoring case.
fn whole_words(text: &[char], known: &[char]) -> Option<(usize, usize)> {
    if known.is_empty() || text.len() < known.len() {
        return None;
    }
    let lower = text
        .iter()
        .flat_map(|c| c.to_lowercase())
        .collect::<Vec<_>>();
    if lower.len() != text.len() {
        return None;
    }
    (0..=lower.len() - known.len()).find_map(|start| {
        let end = start + known.len();
        let boundary = |i: Option<&char>| i.is_none_or(|c| !c.is_alphanumeric());
        (lower[start..end] == *known
            && boundary(start.checked_sub(1).and_then(|i| lower.get(i)))
            && boundary(lower.get(end)))
        .then_some((start, end))
    })
}

/// The part of a line cut by the frame's edge that is the start of `known`
/// (cut on the right: the line ends with it) or its end (cut on the left: the
/// line starts with it), at least [`EDGE_MIN_SHARED`] characters, grown to
/// whole words.
fn edge_span(
    text: &[char],
    known: &[char],
    cut_left: bool,
    cut_right: bool,
) -> Option<(usize, usize)> {
    let longest = text.len().min(known.len());
    if longest < EDGE_MIN_SHARED {
        return None;
    }
    if cut_right
        && let Some(k) = (EDGE_MIN_SHARED..=longest)
            .rev()
            .find(|&k| text[text.len() - k..] == known[..k])
    {
        let mut start = text.len() - k;
        while start > 0 && !text[start - 1].is_whitespace() {
            start -= 1;
        }
        return Some((start, text.len()));
    }
    if cut_left
        && let Some(k) = (EDGE_MIN_SHARED..=longest)
            .rev()
            .find(|&k| text[..k] == known[known.len() - k..])
    {
        let mut end = k;
        while end < text.len() && !text[end].is_whitespace() {
            end += 1;
        }
        return Some((0, end));
    }
    None
}

/// The span of `text` around its longest run of characters shared with
/// `known`, widened to whole tokens, when that run is long enough (the whole
/// of a short known string, or [`KNOWN_MIN_SHARED`] characters of a long one)
/// and is one of the string's ends (the rest cut off or hidden) or most of it
/// ([`KNOWN_MOST`]), not a run from its middle.
fn shared_span(text: &[char], known: &[char]) -> Option<(usize, usize)> {
    if text.is_empty() || known.is_empty() {
        return None;
    }
    let mut best = (0usize, 0usize, 0usize);
    let mut previous = vec![0usize; known.len() + 1];
    let mut current = vec![0usize; known.len() + 1];
    for (i, a) in text.iter().enumerate() {
        for (j, b) in known.iter().enumerate() {
            current[j + 1] = if a == b { previous[j] + 1 } else { 0 };
            if current[j + 1] > best.0 {
                best = (current[j + 1], i + 1, j + 1);
            }
        }
        std::mem::swap(&mut previous, &mut current);
    }
    let (length, end, known_end) = best;
    if length < KNOWN_MIN_SHARED.min(known.len()) {
        return None;
    }
    let one_end = known_end == length || known_end == known.len();
    if !one_end && (length as f32) < known.len() as f32 * KNOWN_MOST {
        return None;
    }
    let mut start = end - length;
    let mut end = end;
    while start > 0 && !text[start - 1].is_whitespace() {
        start -= 1;
    }
    while end < text.len() && !text[end].is_whitespace() {
        end += 1;
    }
    Some((start, end))
}

/// Adds the lines of a detection at the frame's scale that no line found
/// at the lowered scale overlaps (small text the lowered scale cannot see).
fn add_unseen_lines(mut lines: Vec<Rect>, fine: impl Iterator<Item = Rect>) -> Vec<Rect> {
    let coarse = lines.len();
    for r in fine {
        if !lines[..coarse].iter().any(|l| l.intersection(&r) > 0.0)
            && !lines[coarse..].iter().any(|l| l.iou(&r) > 0.6)
        {
            lines.push(r);
        }
    }
    lines
}

/// Joins boxes on one row whose horizontal gap is under half a line height
/// (one line split inside a token): of the same text height on the same
/// baseline, or, for large text, where the detector splits most, boxes that
/// overlap vertically and differ in height by up to 40%.
fn merge_row_boxes(mut lines: Vec<Rect>) -> Vec<Rect> {
    let joinable = |a: &Rect, b: &Rect| {
        let height = a.h.min(b.h);
        let gap = b.x - a.right();
        let aligned = if height >= LARGE_TEXT {
            let vertical = a.bottom().min(b.bottom()) - a.y.max(b.y);
            (a.h - b.h).abs() <= height * 0.4 && vertical > height * 0.6
        } else {
            let centre = (a.y + a.h * 0.5 - (b.y + b.h * 0.5)).abs();
            (a.h - b.h).abs() <= height * 0.15 && centre <= height * 0.2
        };
        b.x >= a.x && aligned && gap < height * 0.5 && gap > -(height * 0.3).max(2.0)
    };
    loop {
        let n = lines.len();
        let pair = (0..n)
            .flat_map(|i| (0..n).map(move |j| (i, j)))
            .find(|&(i, j)| i != j && joinable(&lines[i], &lines[j]));
        let Some((i, j)) = pair else {
            return lines;
        };
        lines[i] = lines[i].union(&lines[j]);
        lines.remove(j);
    }
}

/// How much of the smaller of two boxes on the same row the other covers.
fn overlap(a: &Rect, b: &Rect) -> f32 {
    let vertical = a.bottom().min(b.bottom()) - a.y.max(b.y);
    if vertical < 0.5 * a.h.min(b.h) {
        return 0.0;
    }
    let horizontal = a.right().min(b.right()) - a.x.max(b.x);
    if horizontal <= 0.0 {
        return 0.0;
    }
    horizontal / a.w.min(b.w).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixel-by-pixel comparison the read cache is defined by.
    fn reference_match(a: &Thumb, b: &Thumb, dx: i32, dy: i32) -> bool {
        let x_start = (-dx).max(0) as usize;
        let x_end = (a.width as i32 - dx).min(b.width as i32);
        let y_start = (-dy).max(0) as usize;
        let y_end = (a.height as i32 - dy).min(b.height as i32);
        if x_end <= x_start as i32 || y_end <= y_start as i32 {
            return false;
        }
        let (x_end, y_end) = (x_end as usize, y_end as usize);
        if x_end - x_start + 4 < a.width.max(b.width)
            || y_end - y_start + 3 < a.height.max(b.height)
        {
            return false;
        }
        let (mut total, mut count) = (0u64, 0u64);
        let mut column = x_start;
        while column < x_end {
            let block_end = (column + THUMB_BLOCK).min(x_end);
            let mut sum = 0u32;
            for y in y_start..y_end {
                let ya = (y as i32 + dy) as usize;
                for x in column..block_end {
                    let xa = (x as i32 + dx) as usize;
                    sum +=
                        u32::from(a.pixels[ya * a.width + xa].abs_diff(b.pixels[y * b.width + x]));
                }
            }
            let pixels = ((block_end - column) * (y_end - y_start)) as u32;
            if sum / pixels > THUMB_BLOCK_MAX {
                return false;
            }
            total += u64::from(sum);
            count += u64::from(pixels);
            column = block_end;
        }
        total / count.max(1) <= u64::from(THUMB_MEAN)
    }

    #[test]
    fn cache_match_agrees_with_the_pixel_comparison() {
        let mut seed = 99u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            seed >> 16
        };
        let (mut agree, mut matched) = (0, 0);
        for _ in 0..3000 {
            let (w, h) = (8 + next() as usize % 120, 4 + next() as usize % 30);
            let base = (0..w * h)
                .map(|_| if next() % 4 == 0 { 30 } else { 230 })
                .collect::<Vec<u8>>();
            let a = Thumb::new(w, h, base.clone());
            let (bw, bh) = (
                (w as i32 + next() as i32 % 9 - 4).max(2) as usize,
                (h as i32 + next() as i32 % 7 - 3).max(2) as usize,
            );
            let noise = next() % 40;
            let (ox, oy) = (next() as usize % 3, next() as usize % 3);
            let pixels = (0..bw * bh)
                .map(|i| {
                    let (x, y) = (i % bw + ox, i / bw + oy);
                    let v = if x < w && y < h { base[y * w + x] } else { 230 };
                    let n = (next() % (noise + 1)) as i32 - noise as i32 / 2;
                    let v = if next() % 50 == 0 { 255 - v } else { v };
                    (i32::from(v) + n).clamp(0, 255) as u8
                })
                .collect::<Vec<u8>>();
            let b = Thumb::new(bw, bh, pixels);
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let expected = reference_match(&a, &b, dx, dy);
                    assert_eq!(
                        aligned_match(&a, &b, dx, dy),
                        expected,
                        "{w}x{h} {bw}x{bh} {dx},{dy}"
                    );
                    agree += 1;
                    matched += usize::from(expected);
                }
            }
        }
        assert!(matched > 100 && matched < agree, "{matched} of {agree}");
    }

    /// A frame with a pseudo-random "line of text" of `glyphs` 10 px glyphs
    /// drawn at (x, y), 20 px tall, with `noise` added to every pixel.
    fn frame_with_line(x: usize, y: usize, glyphs: &[u8], noise: u8) -> RgbImage {
        let mut image = RgbImage::new(640, 120);
        image.data.fill(240);
        let mut seed = 7u32;
        for (index, glyph) in glyphs.iter().enumerate() {
            for gy in 0..20 {
                for gx in 0..10 {
                    let bits = u32::from(*glyph);
                    let on = (bits & 1 != 0 && (2..4).contains(&gx))
                        || (bits & 2 != 0 && (6..8).contains(&gx))
                        || (bits & 4 != 0 && (3..5).contains(&gy))
                        || (bits & 8 != 0 && (9..11).contains(&gy))
                        || (bits & 16 != 0 && (15..17).contains(&gy))
                        || (bits & 32 != 0 && gx + 1 == gy / 2);
                    let px = ((y + gy) * 640 + x + index * 10 + gx) * 3;
                    let value = if on { 30u8 } else { 240 };
                    image.data[px..px + 3].fill(value);
                }
            }
        }
        for value in &mut image.data {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let n = (seed >> 16) as u8 % (noise + 1);
            *value = value.saturating_add(n).saturating_sub(noise / 2);
        }
        image
    }

    #[test]
    fn a_line_cut_by_the_frame_edge_matches_the_start_or_end_of_a_known_string() {
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        let known = chars("sk_live_51Hq7x2Ab");
        assert_eq!(
            edge_span(&chars("key: sk_li"), &known, false, true),
            Some((5, 10))
        );
        assert_eq!(edge_span(&chars("key: sk_li"), &known, true, false), None);
        assert_eq!(
            edge_span(&chars("7x2Ab rotated"), &known, true, false),
            Some((0, 5))
        );
        assert_eq!(edge_span(&chars("key: sk"), &known, false, true), None);
    }

    #[test]
    fn a_short_gap_between_owned_masks_at_one_spot_is_held() {
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.frame_times = (0..120).map(|i| f64::from(i) / 30.0).collect();
        let region = |start: f64, end: f64, y: f32| RedactionRegion {
            id: String::new(),
            segment: 0,
            category: RedactCategory::Phone,
            start,
            end,
            keys: vec![RedactionKey {
                t: start,
                x: 0.1,
                y,
                w: 0.2,
                h: 0.04,
            }],
            shape: None,
        };
        let mut regions = vec![
            region(0.0, 0.5, 0.2),
            region(0.6, 1.0, 0.2),
            region(2.5, 3.0, 0.2),
            region(1.1, 1.4, 0.6),
            region(1.1, 1.4, 0.2),
        ];
        scan.bridge_gaps(&mut regions, &[true, true, true, true, false], 1.0 / 30.0);
        assert_eq!(regions[0].end, 0.6, "a 3 frame gap at one spot is held");
        assert_eq!(
            regions[1].end, 1.0,
            "not to another spot or an unowned mask"
        );
        assert_eq!(regions[2].end, 3.0);
    }

    fn held_frame_scan() -> Scan {
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        scan.end_time = Some(5.0);
        scan.frame_times = vec![0.0, 0.03, 2.0, 2.03];
        scan.readings.push(Reading {
            text: "jo@example.net".into(),
            spans: (0..14)
                .map(|i| (i as f32 / 14.0, (i + 1) as f32 / 14.0))
                .collect(),
            own: vec![Finding {
                category: RedactCategory::Email,
                start: 0,
                end: 14,
            }],
            cut_left: false,
            cut_right: false,
            confidence: 1.0,
        });
        let mut identity = Identity::default();
        identity.findings.insert(
            0,
            vec![Finding {
                category: RedactCategory::Email,
                start: 0,
                end: 14,
            }],
        );
        let run = |t0, t1, y| Run {
            t0,
            t1,
            rect: Rect::new(100.0, y, 200.0, 20.0),
            reading: 0,
        };
        identity.runs = vec![run(0.0, 0.03, 100.0), run(2.0, 2.03, 300.0)];
        scan.identities.push(identity);
        scan
    }

    #[cfg(not(feature = "ablation"))]
    #[test]
    fn environment_variables_change_nothing_in_a_normal_build() {
        let before = held_frame_scan().regions();
        // SAFETY: only this test writes this variable, and a normal build
        // never reads it.
        unsafe {
            std::env::set_var(
                "CAP_REDACT_OFF",
                "cache,tiles,propagate,pad,strips,rowmerge,known,alternatives",
            );
        }
        let scan = held_frame_scan();
        assert_eq!(scan.switches, Switches::all_on());
        assert_eq!(Switches::from_env(), Switches::all_on());
        let after = held_frame_scan().regions();
        assert_eq!(
            serde_json::to_string(&before).unwrap(),
            serde_json::to_string(&after).unwrap()
        );
    }

    #[test]
    fn disabling_faces_preserves_text_masks_at_every_frame() {
        use cap_project::{
            AutoRedactConfiguration,
            redaction::{RedactionIndex, Redactions},
        };

        let mut scan = held_frame_scan();
        let settings = AutoRedactConfiguration::default();
        let original = Redactions {
            regions: scan.regions(),
            ..Default::default()
        };
        assert!(!original.regions.is_empty());
        let before = RedactionIndex::new(&original, &settings);
        let mut faces = crate::face::Tracks::new(0, 0.96);
        faces.update(
            0.,
            &GrayImage::new(1000, 500),
            None,
            vec![Rect::new(100., 100., 32., 40.)],
        );
        scan.faces = Some(faces);
        let mixed = Redactions {
            regions: scan.regions(),
            ..Default::default()
        };
        assert_eq!(mixed.regions.len(), original.regions.len() + 1);
        let after = RedactionIndex::new(&mixed, &settings);
        for time in scan.frame_times {
            assert_eq!(before.rects_at(0, time), after.rects_at(0, time));
        }
    }

    #[test]
    fn new_text_under_a_line_is_a_new_line_but_a_misread_is_not() {
        let mut scan = Scan::new(0, 1000, 500, 960);
        let read = |text: &str, confidence| Reading {
            text: text.into(),
            spans: Vec::new(),
            own: Vec::new(),
            cut_left: false,
            cut_right: false,
            confidence,
        };
        for (text, confidence) in [
            ("jane.roe@mail.example - Search", 0.97),
            ("Jane Roe | Profile", 0.97),
            ("jane.roe@rnail.example - Search", 0.95),
            ("jane.roe", 0.97),
            ("Jane Roe | Profile", 0.6),
        ] {
            scan.readings.push(read(text, confidence));
        }
        let mut identity = Identity::default();
        identity.findings.insert(
            0,
            vec![Finding {
                category: RedactCategory::Email,
                start: 0,
                end: 21,
            }],
        );
        scan.identities.push(identity);
        assert!(scan.is_other_text(0, 1));
        assert!(!scan.is_other_text(0, 2));
        assert!(!scan.is_other_text(0, 3));
        assert!(!scan.is_other_text(0, 4));
        scan.readings.push(read("Jane Roe", 0.97));
        assert!(scan.is_other_text(0, 5));
    }

    #[test]
    fn an_email_mask_lasts_as_long_as_its_line_shows_a_misread_of_it() {
        let mut scan = held_frame_scan();
        scan.end_time = Some(12.0);
        scan.frame_times = (0..360).map(|i| f64::from(i) / 30.0).collect();
        let read = |text: &str, own: Vec<Finding>, confidence| Reading {
            text: text.into(),
            spans: (0..text.len())
                .map(|i| {
                    (
                        i as f32 / text.len() as f32,
                        (i + 1) as f32 / text.len() as f32,
                    )
                })
                .collect(),
            own,
            cut_left: false,
            cut_right: false,
            confidence,
        };
        let hit = Finding {
            category: RedactCategory::Email,
            start: 0,
            end: 15,
        };
        scan.readings = vec![
            read("jo@mail.example", vec![hit], 1.0),
            read("jo@rnail.example", Vec::new(), 0.9),
        ];
        scan.identities[0].findings.insert(0, vec![hit]);
        let run = |t0, t1, reading| Run {
            t0,
            t1,
            rect: Rect::new(100.0, 100.0, 200.0, 20.0),
            reading,
        };
        scan.identities[0].runs = vec![run(0.0, 0.5, 0), run(0.5, 8.0, 1)];
        let regions = scan.regions();
        let masked = |t| regions.iter().any(|region| region.rect_at(t).is_some());
        assert!(masked(7.0), "{regions:?}");
        assert!(!masked(10.0), "{regions:?}");
    }

    #[test]
    fn a_held_email_mask_grows_with_a_zoomed_line() {
        let mut scan = held_frame_scan();
        scan.end_time = Some(4.0);
        scan.frame_times = (0..120).map(|i| f64::from(i) / 30.0).collect();
        let read = |text: &str, own: Vec<Finding>| Reading {
            text: text.into(),
            spans: (0..text.len())
                .map(|i| {
                    (
                        i as f32 / text.len() as f32,
                        (i + 1) as f32 / text.len() as f32,
                    )
                })
                .collect(),
            own,
            cut_left: false,
            cut_right: false,
            confidence: 1.0,
        };
        let hit = Finding {
            category: RedactCategory::Email,
            start: 0,
            end: 15,
        };
        scan.readings = vec![
            read("jo@mail.example", vec![hit]),
            read("jo@rnail.example", Vec::new()),
        ];
        scan.identities[0].findings.insert(0, vec![hit]);
        scan.identities[0].runs = vec![
            Run {
                t0: 0.0,
                t1: 0.5,
                rect: Rect::new(100.0, 100.0, 200.0, 20.0),
                reading: 0,
            },
            Run {
                t0: 0.5,
                t1: 2.0,
                rect: Rect::new(100.0, 100.0, 400.0, 40.0),
                reading: 1,
            },
        ];
        let regions = scan.regions();
        let width = |t| {
            regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .map(|rect| rect.w)
                .fold(0.0f32, f32::max)
        };
        assert!(width(1.5) > width(0.25) * 1.8, "{regions:?}");
    }

    /// A scan of one line with a run per `(t0, t1, text, own)`: an email over
    /// the whole text joined from a wrap on every run, and found by the
    /// line's own read too where `own`.
    fn joined_email_scan(runs: &[(f64, f64, &str, bool)]) -> Vec<RedactionRegion> {
        email_scan(runs, true)
    }

    /// [`joined_email_scan`] with the join only where `joined`.
    fn email_scan(runs: &[(f64, f64, &str, bool)], joined: bool) -> Vec<RedactionRegion> {
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        scan.end_time = Some(4.0);
        scan.frame_times = (0..120).map(|i| f64::from(i) / 30.0).collect();
        let mut identity = Identity::default();
        for (index, &(t0, t1, text, own)) in runs.iter().enumerate() {
            let hit = Finding {
                category: RedactCategory::Email,
                start: 0,
                end: text.len(),
            };
            scan.readings.push(Reading {
                text: text.into(),
                spans: (0..text.len())
                    .map(|i| {
                        (
                            i as f32 / text.len() as f32,
                            (i + 1) as f32 / text.len() as f32,
                        )
                    })
                    .collect(),
                own: if own { vec![hit] } else { Vec::new() },
                cut_left: false,
                cut_right: false,
                confidence: 1.0,
            });
            if joined {
                identity.strict_joins.insert(index as u32, vec![hit]);
            }
            if own {
                identity.findings.insert(index as u32, vec![hit]);
            }
            identity.runs.push(Run {
                t0,
                t1,
                rect: Rect::new(100.0, 100.0, 200.0, 20.0),
                reading: index as u32,
            });
        }
        scan.identities.push(identity);
        scan.regions()
    }

    #[test]
    fn both_halves_of_a_wrapped_email_are_masked() {
        // The lower line shows no '@' and reads no address of its own.
        let lines = [
            ("Write to jane.doe@ex", Rect::new(100.0, 100.0, 200.0, 20.0)),
            ("ample.com today", Rect::new(100.0, 124.0, 150.0, 20.0)),
        ];
        let contexts = lines
            .iter()
            .map(|&(text, r)| LineContext {
                text,
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            })
            .collect::<Vec<_>>();
        let joins = crate::classify::strict_email_joins(&contexts);
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        scan.end_time = Some(4.0);
        scan.frame_times = (0..120).map(|i| f64::from(i) / 30.0).collect();
        for (index, (&(text, rect), joined)) in lines.iter().zip(joins).enumerate() {
            let own = classify_line(text)
                .into_iter()
                .filter(|f| f.category == RedactCategory::Email)
                .collect::<Vec<_>>();
            assert!(!joined.is_empty(), "{text}");
            assert!(index == 0 || own.is_empty(), "{text}: {own:?}");
            let len = text.chars().count();
            scan.readings.push(Reading {
                text: text.into(),
                spans: (0..len)
                    .map(|i| (i as f32 / len as f32, (i + 1) as f32 / len as f32))
                    .collect(),
                own: own.clone(),
                cut_left: false,
                cut_right: false,
                confidence: 1.0,
            });
            let mut identity = Identity::default();
            if !own.is_empty() {
                identity.findings.insert(index as u32, own);
            }
            identity.strict_joins.insert(index as u32, joined);
            identity.runs.push(Run {
                t0: 0.0,
                t1: 1.0,
                rect,
                reading: index as u32,
            });
            scan.identities.push(identity);
        }
        let regions = scan.regions();
        // Whether a mask at `t` covers the line's characters `from..to`.
        let covered = |line: Rect, from: f32, to: f32, t: f64| {
            regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .any(|m| {
                    m.x * 1000.0 <= line.x + from * line.w + 0.5
                        && (m.x + m.w) * 1000.0 >= line.x + to * line.w - 0.5
                        && m.y * 500.0 <= line.y + 0.5
                        && (m.y + m.h) * 500.0 >= line.bottom() - 0.5
                })
        };
        for t in [0.1, 0.5, 0.9] {
            assert!(covered(lines[0].1, 9.0 / 20.0, 1.0, t), "{t} {regions:?}");
            assert!(covered(lines[1].1, 0.0, 9.0 / 15.0, t), "{t} {regions:?}");
        }
    }

    #[test]
    fn a_joined_email_the_line_also_reads_is_masked() {
        let regions = joined_email_scan(&[(0.0, 1.0, "jo@example.com", true)]);
        assert_eq!(regions.len(), 1, "{regions:?}");
        assert!(regions[0].rect_at(0.5).is_some(), "{regions:?}");
    }

    #[test]
    fn a_join_only_stretch_after_a_gap_is_masked_too() {
        let regions = joined_email_scan(&[
            (0.0, 0.5, "jo@example.com", true),
            (2.0, 2.5, "jo@example.org", false),
        ]);
        let masked = |t| regions.iter().any(|region| region.rect_at(t).is_some());
        assert!(masked(0.25), "{regions:?}");
        assert!(masked(2.25), "{regions:?}");
    }

    #[test]
    fn a_hold_left_over_after_its_hit_ended_is_not_masked() {
        // The line is gone for a few frames after the hit, then shows a
        // noisy read of it again: the hold would start a region of its own.
        let regions = email_scan(
            &[
                (0.0, 0.5, "jo@example.com", true),
                (0.7, 1.0, "jo@exarnple.com", false),
            ],
            false,
        );
        assert_eq!(regions.len(), 1, "{regions:?}");
        assert!(regions[0].rect_at(0.25).is_some(), "{regions:?}");
        assert!(regions[0].rect_at(0.85).is_none(), "{regions:?}");
    }

    #[test]
    fn a_piece_of_an_address_being_typed_is_masked_before_its_hit() {
        let regions = email_scan(
            &[
                (0.0, 0.3, "jo@exa", false),
                (0.5, 1.0, "jo@example.com", true),
            ],
            false,
        );
        let masked = |t| regions.iter().any(|region| region.rect_at(t).is_some());
        assert!(masked(0.15), "{regions:?}");
        assert!(masked(0.75), "{regions:?}");
    }

    #[test]
    fn a_held_email_mask_follows_a_gradual_zoom() {
        let mask = Rect::new(150.0, 97.0, 200.0, 26.0);
        let line = Rect::new(100.0, 100.0, 300.0, 20.0);
        // A tenth larger, as one step of a page zooming in.
        let now = Rect::new(100.0, 100.0, 330.0, 22.0);
        let held = held_rect(mask, line, now);
        let text_end = now.x + (mask.right() - line.x) * 1.1;
        assert!(held.right() >= text_end - 0.01, "{held:?}");
        assert!(held.x <= mask.x && held.bottom() >= now.y + (mask.bottom() - line.y) * 1.1 - 0.01);
        // Nothing changed: the mask only moves with the line.
        let same = held_rect(mask, line, line);
        assert_eq!(
            (same.x, same.y, same.w, same.h),
            (mask.x, mask.y, mask.w, mask.h)
        );
    }

    #[test]
    fn a_held_email_mask_covers_its_line_scaled_either_way() {
        let mask = Rect::new(150.0, 97.0, 200.0, 26.0);
        let line = Rect::new(100.0, 100.0, 300.0, 20.0);
        let contains = |outer: Rect, inner: Rect| {
            outer.x <= inner.x + 0.01
                && outer.y <= inner.y + 0.01
                && outer.right() >= inner.right() - 0.01
                && outer.bottom() >= inner.bottom() - 0.01
        };
        // Taller but narrower, and wider but shorter, than when it was read.
        for now in [
            Rect::new(110.0, 104.0, 240.0, 26.0),
            Rect::new(90.0, 96.0, 390.0, 16.0),
        ] {
            let held = held_rect(mask, line, now);
            let moved = Rect::new(
                mask.x + now.x - line.x,
                mask.y + now.y - line.y,
                mask.w,
                mask.h,
            );
            assert!(contains(held, moved), "{held:?}");
            for zoom in [now.h / line.h, now.w / line.w] {
                let scaled = Rect::new(
                    now.x + (mask.x - line.x) * zoom,
                    now.y + (mask.y - line.y) * zoom,
                    mask.w * zoom,
                    mask.h * zoom,
                );
                assert!(contains(held, scaled), "{zoom} {held:?}");
            }
        }
    }

    #[test]
    fn an_email_mask_stays_on_its_line_for_its_whole_life() {
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        scan.end_time = Some(6.0);
        scan.frame_times = (0..180).map(|i| f64::from(i) / 30.0).collect();
        let hit = Finding {
            category: RedactCategory::Email,
            start: 0,
            end: 15,
        };
        let mut identity = Identity::default();
        // Read whole, then two seconds later read with noise, then as other
        // text: kept on all of them.
        for (index, (t0, t1, text, own)) in [
            (0.0, 0.5, "jo@mail.example", true),
            (2.5, 3.0, "jo@rnail.exarnple", false),
            (4.5, 5.0, "Profile settings", false),
        ]
        .into_iter()
        .enumerate()
        {
            let len = text.chars().count();
            scan.readings.push(Reading {
                text: text.into(),
                spans: (0..len)
                    .map(|i| (i as f32 / len as f32, (i + 1) as f32 / len as f32))
                    .collect(),
                own: if own { vec![hit] } else { Vec::new() },
                cut_left: false,
                cut_right: false,
                confidence: 1.0,
            });
            if own {
                identity.findings.insert(index as u32, vec![hit]);
            }
            identity.runs.push(Run {
                t0,
                t1,
                rect: Rect::new(100.0, 100.0 + 40.0 * index as f32, 200.0, 20.0),
                reading: index as u32,
            });
        }
        scan.identities.push(identity);
        let regions = scan.regions();
        let mask_at = |t, y: f32| {
            regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .any(|m| m.y * 500.0 <= y + 0.5 && (m.y + m.h) * 500.0 >= y + 19.5)
        };
        assert!(mask_at(0.25, 100.0), "{regions:?}");
        assert!(mask_at(2.75, 140.0), "{regions:?}");
        assert!(mask_at(4.75, 180.0), "{regions:?}");
    }

    #[test]
    fn a_slowly_typed_address_is_masked_from_its_fourth_character() {
        // "jane.doe" typed one character at a time over three seconds at
        // 60 fps, long before the address is read whole: every piece of four
        // characters or more is covered.
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 60.0;
        scan.end_time = Some(5.0);
        scan.frame_times = (0..300).map(|i| f64::from(i) / 60.0).collect();
        let address = "jane.doe@example.com";
        let char_w = 12.0;
        let line = |chars: usize| Rect::new(100.0, 100.0, char_w * chars as f32, 20.0);
        let mut identity = Identity::default();
        let mut pieces = Vec::new();
        for typed in 1..=8 {
            let text = &address[..typed];
            let t0 = (typed - 1) as f64 * 0.375;
            pieces.push((t0, text.len()));
            scan.readings.push(Reading {
                text: text.into(),
                spans: (0..typed)
                    .map(|i| (i as f32 / typed as f32, (i + 1) as f32 / typed as f32))
                    .collect(),
                own: Vec::new(),
                cut_left: false,
                cut_right: false,
                confidence: 0.95,
            });
            identity.runs.push(Run {
                t0,
                t1: t0 + 0.375 - 1.0 / 60.0,
                rect: line(typed),
                reading: typed as u32 - 1,
            });
        }
        let hit = Finding {
            category: RedactCategory::Email,
            start: 0,
            end: address.len(),
        };
        scan.readings.push(Reading {
            text: address.into(),
            spans: (0..address.len())
                .map(|i| {
                    (
                        i as f32 / address.len() as f32,
                        (i + 1) as f32 / address.len() as f32,
                    )
                })
                .collect(),
            own: vec![hit],
            cut_left: false,
            cut_right: false,
            confidence: 0.95,
        });
        identity.findings.insert(8, vec![hit]);
        identity.runs.push(Run {
            t0: 3.0,
            t1: 4.0,
            rect: line(address.len()),
            reading: 8,
        });
        scan.identities.push(identity);
        let regions = scan.regions();
        for (t0, chars) in pieces.into_iter().filter(|&(_, chars)| chars >= 4) {
            let t = t0 + 0.18;
            let piece = line(chars);
            let covered = regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .any(|m| {
                    m.x * 1000.0 <= piece.x + 0.5
                        && (m.x + m.w) * 1000.0 >= piece.right() - 0.5
                        && m.y * 500.0 <= piece.y + 0.5
                        && (m.y + m.h) * 500.0 >= piece.bottom() - 0.5
                });
            assert!(covered, "{chars} characters at {t}: {regions:?}");
        }
    }

    #[test]
    fn an_address_deleted_a_character_at_a_time_stays_masked() {
        // "Email: jordan.whitfield@example.com" read whole, then the address
        // deleted with backspace one character every 35 ms at 41 fps, the
        // blinking caret read as a '|' on every other read. Each read joins
        // the line the way the tracker does (a new line when it shows other
        // text): every piece of the address left of four characters or more
        // is covered until the field is empty.
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 41.0;
        scan.end_time = Some(3.0);
        scan.frame_times = (0..123).map(|i| f64::from(i) / 41.0).collect();
        let label = "Email: ";
        let address = "jordan.whitfield@example.com";
        let char_w = 12.0;
        let read = |text: String, own: Vec<Finding>| {
            let chars = text.chars().count();
            Reading {
                text,
                spans: (0..chars)
                    .map(|i| (i as f32 / chars as f32, (i + 1) as f32 / chars as f32))
                    .collect(),
                own,
                cut_left: false,
                cut_right: false,
                confidence: 0.95,
            }
        };
        let hit = Finding {
            category: RedactCategory::Email,
            start: label.len(),
            end: label.len() + address.len(),
        };
        scan.readings
            .push(read(format!("{label}{address}"), vec![hit]));
        let mut identity = Identity::default();
        identity.findings.insert(0, vec![hit]);
        identity.runs.push(Run {
            t0: 0.0,
            t1: 1.0,
            rect: Rect::new(
                100.0,
                100.0,
                char_w * (label.len() + address.len()) as f32,
                20.0,
            ),
            reading: 0,
        });
        scan.identities.push(identity);
        let mut line = 0;
        let mut pieces = Vec::new();
        for (index, left) in (0..address.len()).rev().enumerate() {
            let t0 = 1.0 + 1.0 / 41.0 + index as f64 * 0.035;
            let reading = scan.readings.len() as u32;
            let caret = if index % 2 == 0 { "|" } else { "" };
            scan.readings.push(read(
                format!("{label}{}{caret}", &address[..left]),
                Vec::new(),
            ));
            if scan.is_other_text(line, reading) {
                scan.identities.push(Identity::default());
                line = scan.identities.len() - 1;
            }
            scan.identities[line].runs.push(Run {
                t0,
                t1: t0 + 0.035 - 0.001,
                rect: Rect::new(100.0, 100.0, char_w * (label.len() + left) as f32, 20.0),
                reading,
            });
            pieces.push((t0, left));
        }
        let regions = scan.regions();
        for (t0, chars) in pieces.into_iter().filter(|&(_, chars)| chars >= 4) {
            let t = t0 + 0.0175;
            let piece = Rect::new(
                100.0 + char_w * label.len() as f32,
                100.0,
                char_w * chars as f32,
                20.0,
            );
            let covered = regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .any(|m| {
                    m.x * 1000.0 <= piece.x + 0.5
                        && (m.x + m.w) * 1000.0 >= piece.right() - 0.5
                        && m.y * 500.0 <= piece.y + 0.5
                        && (m.y + m.h) * 500.0 >= piece.bottom() - 0.5
                });
            assert!(covered, "{chars} characters at {t}: {regions:?}");
        }
    }

    #[test]
    fn misreads_just_before_an_email_is_read_carry_its_mask() {
        // The page zooms in: the line reads with its '@' misread for a few
        // frames before the address is read whole at twice the size.
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        scan.end_time = Some(4.0);
        scan.frame_times = (0..120).map(|i| f64::from(i) / 30.0).collect();
        let hit = Finding {
            category: RedactCategory::Email,
            start: 0,
            end: 15,
        };
        let mut identity = Identity::default();
        for (index, (t0, t1, text, w, h, own)) in [
            (0.0, 0.3, "Profile settings", 200.0, 20.0, false),
            (0.3, 0.6, "jo\u{a9}mail.example", 200.0, 20.0, false),
            (0.6, 2.0, "jo@mail.example", 400.0, 40.0, true),
        ]
        .into_iter()
        .enumerate()
        {
            let len = text.chars().count();
            scan.readings.push(Reading {
                text: text.into(),
                spans: (0..len)
                    .map(|i| (i as f32 / len as f32, (i + 1) as f32 / len as f32))
                    .collect(),
                own: if own { vec![hit] } else { Vec::new() },
                cut_left: false,
                cut_right: false,
                confidence: 1.0,
            });
            if own {
                identity.findings.insert(index as u32, vec![hit]);
            }
            identity.runs.push(Run {
                t0,
                t1,
                rect: Rect::new(100.0, 100.0, w, h),
                reading: index as u32,
            });
        }
        scan.identities.push(identity);
        let regions = scan.regions();
        let mask = |t| {
            regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .map(|m| (m.x * 1000.0, (m.x + m.w) * 1000.0, m.h * 500.0))
                .next()
        };
        // The line showed the address later, so its whole life is masked,
        // including the earlier read of other text.
        assert!(mask(0.15).is_some(), "{regions:?}");
        let (left, right, _) = mask(0.45).expect("masked before the hit");
        assert!(
            left <= 100.5 && right >= 299.5,
            "{left} {right} {regions:?}"
        );
        let (left, right, _) = mask(1.0).expect("masked at the hit");
        assert!(
            left <= 100.5 && right >= 499.5,
            "{left} {right} {regions:?}"
        );
    }

    #[test]
    fn a_typed_piece_after_a_label_is_masked_before_the_at() {
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        scan.end_time = Some(4.0);
        scan.frame_times = (0..120).map(|i| f64::from(i) / 30.0).collect();
        let mut identity = Identity::default();
        let line = Rect::new(100.0, 100.0, 270.0, 20.0);
        for (index, (t0, t1, text)) in [
            (0.0, 0.5, "Email: jane.doe"),
            (0.5, 1.0, "Email: jane.doe@example.com"),
        ]
        .into_iter()
        .enumerate()
        {
            let own = classify_line(text)
                .into_iter()
                .filter(|f| f.category == RedactCategory::Email)
                .collect::<Vec<_>>();
            assert_eq!(own.is_empty(), index == 0, "{text}: {own:?}");
            let len = text.chars().count();
            scan.readings.push(Reading {
                text: text.into(),
                spans: (0..len)
                    .map(|i| (i as f32 / len as f32, (i + 1) as f32 / len as f32))
                    .collect(),
                own: own.clone(),
                cut_left: false,
                cut_right: false,
                confidence: 1.0,
            });
            if !own.is_empty() {
                identity.findings.insert(index as u32, own);
            }
            // The line grows as the address is typed in.
            let rect = Rect::new(line.x, line.y, line.w * len as f32 / 27.0, line.h);
            identity.runs.push(Run {
                t0,
                t1,
                rect,
                reading: index as u32,
            });
        }
        scan.identities.push(identity);
        let regions = scan.regions();
        // "jane.doe" is characters 7..15 of the 15 the first read shows.
        let typed = Rect::new(
            line.x + line.w * 7.0 / 27.0,
            line.y,
            line.w * 8.0 / 27.0,
            line.h,
        );
        for t in [0.1, 0.25, 0.4] {
            let covered = regions
                .iter()
                .filter_map(|region| region.rect_at(t))
                .any(|m| {
                    m.x * 1000.0 <= typed.x + 0.5
                        && (m.x + m.w) * 1000.0 >= typed.right() - 0.5
                        && m.y * 500.0 <= typed.y + 0.5
                        && (m.y + m.h) * 500.0 >= typed.bottom() - 0.5
                });
            assert!(covered, "{t} {regions:?}");
        }
    }

    #[test]
    fn a_label_alone_is_not_a_typed_piece() {
        assert_eq!(
            typed_piece("Email: jane.doe", 15, &["jane.doe@example.com"]),
            Some((7, 15))
        );
        assert_eq!(
            typed_piece("Email:jane.doe", 14, &["jane.doe@example.com"]),
            Some((6, 14))
        );
        assert_eq!(typed_piece("Email: ja", 9, &["jane.doe@example.com"]), None);
        assert_eq!(
            typed_piece("Email: jane.doe", 15, &["john@example.com"]),
            None
        );
        assert_eq!(typed_piece("jo@exa", 6, &["jo@example.com"]), Some((0, 6)));
        assert_eq!(typed_piece("Email: jane.doe", 15, &[]), None);
    }

    #[test]
    fn a_long_line_is_looked_at_once() {
        // Twenty thousand characters of short words, then the typed piece.
        let mut text = "ab ".repeat(6_664);
        text.push_str("Email: jane.doe");
        let len = text.chars().count();
        let start = std::time::Instant::now();
        assert_eq!(
            typed_piece(&text, len, &["jane.doe@example.com"]),
            Some((len - 8, len))
        );
        assert_eq!(typed_piece(&text, len, &["john@example.com"]), None);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(250),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_held_frame_keeps_its_mask_until_the_next_frame() {
        let mut scan = held_frame_scan();
        let regions = scan.regions();
        assert_eq!(regions.len(), 1, "{regions:?}");
        let region = &regions[0];
        assert!(region.rect_at(1.99).unwrap().y < 0.25, "{region:?}");
        assert!(region.rect_at(2.0).unwrap().y > 0.5, "{region:?}");
        assert!(region.rect_at(4.9).is_some(), "{region:?}");
    }

    #[test]
    fn small_lines_the_lowered_scale_missed_are_added() {
        let coarse = vec![Rect::new(100.0, 100.0, 500.0, 60.0)];
        let fine = [
            Rect::new(100.0, 100.0, 300.0, 60.0),
            Rect::new(100.0, 300.0, 400.0, 12.0),
            Rect::new(101.0, 300.0, 400.0, 12.0),
            Rect::new(100.0, 318.0, 400.0, 12.0),
        ];
        let lines = add_unseen_lines(coarse.clone(), fine.into_iter());
        assert_eq!(lines, vec![coarse[0], fine[1], fine[3]], "{lines:?}");
    }

    #[test]
    fn same_line_matches_at_another_place_and_after_reencoding() {
        let glyphs = b"jess@example.net";
        let a = frame_with_line(20, 10, glyphs, 0);
        let b = frame_with_line(117, 63, glyphs, 6);
        let ta = thumbnail(&a.luma(), Rect::new(20.0, 10.0, 160.0, 20.0)).unwrap();
        let tb = thumbnail(&b.luma(), Rect::new(117.0, 63.0, 160.0, 20.0)).unwrap();
        assert!(thumbs_match(&ta, &tb));
        let jittered = thumbnail(&b.luma(), Rect::new(116.0, 62.0, 162.0, 21.0)).unwrap();
        assert!(thumbs_match(&ta, &jittered));
    }

    #[test]
    fn one_changed_character_is_read_again() {
        let a = frame_with_line(20, 10, b"4111 1111 1111 1111", 0);
        let b = frame_with_line(20, 10, b"4111 1111 1171 1111", 0);
        let rect = Rect::new(20.0, 10.0, 190.0, 20.0);
        let ta = thumbnail(&a.luma(), rect).unwrap();
        let tb = thumbnail(&b.luma(), rect).unwrap();
        assert!(!thumbs_match(&ta, &tb));
    }

    #[test]
    fn an_l_shaped_band_stays_two_thin_blocks() {
        let mut map = ChangeMap::new(320, 320);
        for ty in 0..map.rows {
            for tx in 0..map.cols {
                map.bits[ty * map.cols + tx] = ty < 2 || tx < 2;
            }
        }
        let blocks = tile_blocks(&map);
        let area: f32 = blocks.iter().map(Rect::area).sum();
        let tiles = map.bits.iter().filter(|b| **b).count() as f32;
        assert!(area <= tiles * (TILE * TILE) as f32 * 1.01, "{blocks:?}");
        assert!(blocks.len() <= 3, "{blocks:?}");
    }

    #[test]
    fn a_token_split_on_one_row_is_joined_but_columns_stay_apart() {
        let lines = vec![
            Rect::new(300.0, 100.0, 150.0, 40.0),
            Rect::new(100.0, 101.0, 190.0, 40.0),
            Rect::new(600.0, 100.0, 120.0, 40.0),
            Rect::new(100.0, 160.0, 200.0, 40.0),
            Rect::new(100.0, 300.0, 100.0, 20.0),
            Rect::new(205.0, 295.0, 100.0, 30.0),
        ];
        let merged = merge_row_boxes(lines);
        assert_eq!(merged.len(), 5, "{merged:?}");
        assert!(merged.iter().any(|r| r.x == 100.0 && r.right() == 450.0));
    }

    #[test]
    fn known_names_match_whole_words_and_addresses_seed_them() {
        let mut known = Vec::new();
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        record_known(&mut known, RedactCategory::Name, &chars("Jane Roe"));
        record_known(
            &mut known,
            RedactCategory::Email,
            &chars("rosa_testa@example.org"),
        );
        record_known(
            &mut known,
            RedactCategory::Email,
            &chars("juno+test99@example.org"),
        );
        let names = known
            .iter()
            .filter(|(c, _)| *c == RedactCategory::Name)
            .map(|(_, k)| k.iter().collect::<String>())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["jane roe", "rosa testa", "juno test"]);
        assert_eq!(
            whole_words(&chars("Best, Jane Roe"), &chars("jane roe")),
            Some((6, 14))
        );
        assert_eq!(
            whole_words(&chars("Rosa Testa joined"), &chars("rosa testa")),
            Some((0, 10))
        );
        assert_eq!(
            whole_words(&chars("Jane Roebuck"), &chars("jane roe")),
            None
        );
    }

    #[test]
    fn a_line_settles_phone_against_its_address_reads() {
        // Each line is read for a while, then another way. A misread of one
        // frame (mid-scroll) on a line shown for seconds as a valid IPv4
        // address does not make it a phone; a phone by its own shape, or a
        // phone shown for seconds before an address takes its place (a table
        // slot scrolling), stays one.
        let frame = 1.0 / 30.0;
        let cases: [(&[(&str, f64)], bool); 7] = [
            (
                &[
                    ("198.51.100.41", 5.0),
                    ("00.01.800.79", frame),
                    ("198.51.100.41", 3.0),
                ],
                false,
            ),
            (&[("198.51.100.69", 5.0), ("00.01.800.00", frame)], false),
            (&[("02.123.45.67", 4.0)], true),
            (&[("020.7946.0123", 4.0)], true),
            (&[("415.555.0132", 4.0)], true),
            (
                &[
                    ("415.555.0132", 3.0),
                    ("41.55.50.132", frame),
                    ("415.555.0132", 3.0),
                ],
                true,
            ),
            (&[("01632 960123", 3.0), ("198.51.100.41", 3.0)], true),
        ];
        for (reads, phone) in cases {
            let mut scan = Scan::new(0, 1000, 500, 960);
            scan.fps_estimate = 30.0;
            let end = reads.iter().map(|(_, seconds)| seconds).sum::<f64>();
            scan.end_time = Some(end);
            scan.frame_times = (0..(end * 30.0).ceil() as usize + 1)
                .map(|i| i as f64 / 30.0)
                .collect();
            let mut identity = Identity::default();
            let mut t0 = 0.0;
            for (index, (text, seconds)) in reads.iter().enumerate() {
                let own = classify_line(text);
                let chars = text.chars().count();
                scan.readings.push(Reading {
                    text: (*text).into(),
                    spans: (0..chars)
                        .map(|i| (i as f32 / chars as f32, (i + 1) as f32 / chars as f32))
                        .collect(),
                    own: own.clone(),
                    cut_left: false,
                    cut_right: false,
                    confidence: 0.95,
                });
                identity.findings.insert(index as u32, own);
                identity.runs.push(Run {
                    t0,
                    t1: t0 + seconds - frame,
                    rect: Rect::new(100.0, 100.0, 120.0, 20.0),
                    reading: index as u32,
                });
                t0 += seconds;
            }
            scan.identities.push(identity);
            let found = scan
                .regions()
                .iter()
                .any(|r| r.category == RedactCategory::Phone);
            assert_eq!(found, phone, "{reads:?}");
        }
    }

    /// Whether a phone mask covers time `t` on one line read as `reads`
    /// (text, seconds shown) one after another.
    fn settled_phone_at(reads: &[(&str, f64)], t: f64) -> bool {
        let frame = 1.0 / 30.0;
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.fps_estimate = 30.0;
        let end = reads.iter().map(|(_, seconds)| seconds).sum::<f64>();
        scan.end_time = Some(end);
        scan.frame_times = (0..(end * 30.0).ceil() as usize + 1)
            .map(|i| i as f64 / 30.0)
            .collect();
        let mut identity = Identity::default();
        let mut t0 = 0.0;
        for (index, (text, seconds)) in reads.iter().enumerate() {
            let own = classify_line(text);
            let chars = text.chars().count();
            scan.readings.push(Reading {
                text: (*text).into(),
                spans: (0..chars)
                    .map(|i| (i as f32 / chars as f32, (i + 1) as f32 / chars as f32))
                    .collect(),
                own: own.clone(),
                cut_left: false,
                cut_right: false,
                confidence: 0.95,
            });
            identity.findings.insert(index as u32, own);
            identity.runs.push(Run {
                t0,
                t1: t0 + seconds - frame,
                rect: Rect::new(100.0, 100.0, 120.0, 20.0),
                reading: index as u32,
            });
            t0 += seconds;
        }
        scan.identities.push(identity);
        scan.regions()
            .iter()
            .filter(|r| r.category == RedactCategory::Phone)
            .any(|r| r.rect_at(t).is_some())
    }

    #[test]
    fn a_brief_weak_read_on_a_line_read_as_a_phone_stays_masked() {
        // A line read as "415-555-0132" for two seconds, once (one frame) as
        // a weaker phone, then as an address for two seconds: the weak frame
        // stays masked as a phone.
        let frame = 1.0 / 30.0;
        let reads = [
            ("415-555-0132", 2.0),
            ("0415 555 0132", frame),
            ("198.51.100.41", 2.0),
        ];
        assert!(settled_phone_at(&reads, 2.0 + frame / 2.0));
    }

    #[test]
    fn a_phone_shown_briefly_in_a_slot_that_shows_an_address_stays_phone() {
        // A slot that cycles values (a feed, a fast scroll) shows a phone for
        // one frame between reads of an address: the phone stays masked.
        let frame = 1.0 / 30.0;
        let reads = [
            ("198.51.100.41", 0.75),
            ("020 7946 0958", frame),
            ("198.51.100.41", 0.75),
        ];
        assert!(settled_phone_at(&reads, 0.75 + frame / 2.0));
    }

    #[test]
    fn a_domain_alone_does_not_match_a_known_address() {
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.known.push((
            RedactCategory::Email,
            "jane.roe@example.com".chars().collect(),
        ));
        for text in [
            "profile.example.com/in/jane-roe",
            "write to jane.roe@example.com",
        ] {
            scan.readings.push(Reading {
                text: text.into(),
                spans: Vec::new(),
                own: Vec::new(),
                cut_left: false,
                cut_right: false,
                confidence: 1.0,
            });
        }
        scan.refresh_known();
        let found = |reading: u32| scan.by_known.get(&reading).map_or(0, |(_, f)| f.len());
        assert_eq!(found(0), 0);
        assert_eq!(found(1), 1);
    }

    #[test]
    fn the_visible_tail_of_a_known_key_is_found() {
        let known = "pypi-AgEIcHlwaS5vcmcEHDxIQCpcjVXDKwS7Xt0"
            .chars()
            .collect::<Vec<_>>();
        let tail = "token: CpcjVXDKwS7Xt0eiHw".chars().collect::<Vec<_>>();
        assert_eq!(shared_span(&tail, &known), Some((7, 25)));
        let other = "https://example.com/settings".chars().collect::<Vec<_>>();
        assert_eq!(shared_span(&other, &known), None);
        let middle = "ref AgEIcHlwaS5vcm ok".chars().collect::<Vec<_>>();
        assert_eq!(shared_span(&middle, &known), None);
    }

    #[test]
    fn overlap_pairs_a_growing_line_with_its_prefix() {
        let prefix = Rect::new(100.0, 50.0, 30.0, 20.0);
        let grown = Rect::new(99.0, 51.0, 120.0, 20.0);
        assert!(overlap(&prefix, &grown) > 0.9);
        let other_row = Rect::new(100.0, 80.0, 120.0, 20.0);
        assert_eq!(overlap(&prefix, &other_row), 0.0);
        let beside = Rect::new(200.0, 50.0, 60.0, 20.0);
        assert_eq!(overlap(&prefix, &beside), 0.0);
    }

    #[test]
    fn a_line_keeps_the_categories_of_every_finding_it_had() {
        // A fresh read is compared with the categories its line was found
        // with over its whole life, kept as findings are added.
        let mut scan = Scan::new(0, 1000, 500, 960);
        scan.identities.push(Identity::default());
        for text in ["mail jane.roe@example.com", "call 415-555-0132"] {
            scan.readings.push(Reading {
                text: text.into(),
                spans: Vec::new(),
                own: classify_line(text),
                cut_left: false,
                cut_right: false,
                confidence: 0.95,
            });
            scan.live = vec![Live {
                identity: 0,
                rect: Rect::new(100.0, 100.0, 300.0, 20.0),
                reading: scan.readings.len() as u32 - 1,
                state: LineState::Touched,
            }];
            scan.classify_around(&[0]);
        }
        let walked = scan.identities[0]
            .findings
            .values()
            .flatten()
            .map(|f| f.category)
            .collect::<HashSet<_>>();
        assert_eq!(
            walked,
            HashSet::from([RedactCategory::Email, RedactCategory::Phone])
        );
        assert_eq!(scan.identities[0].categories, walked);
    }
}
