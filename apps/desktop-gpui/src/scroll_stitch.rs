//! Frames are matched on per-line hashes and brightness profiles. Lines
//! that stay put at the top and bottom while the rest moves are a sticky
//! header and footer: they are left out of the matching and drawn once.
//! Horizontal scrolling runs the same code on transposed frames.

use std::cmp::Ordering;

use cap_gpui_kernels::scroll::{self, Profile, hash_line, push_rgb};

const MIN_OVERLAP_LINES: usize = 12;
const MIN_OVERLAP_SHARE: usize = 8;
const MIN_EXACT_SHARE: f32 = 0.5;
/// Mean brightness difference per profile bin under which two lines are
/// the same content drawn slightly differently (anti-aliasing, a fractional
/// scroll position).
const PROFILE_TOLERANCE: f32 = 3.0;
const PROFILE_SEARCH_SAMPLES: usize = 64;
/// A moving part shorter than this is noise (a blinking caret), not a
/// scroll.
const MIN_MOVING_LINES: usize = 16;
/// A near match must also hold line by line: repeated rows can average out
/// to a low error at the wrong shift while a narrow strip of each line (a
/// row number, an avatar) differs completely.
const LINE_TOLERANCE: u32 = 8;
const MIN_LINE_SHARE: f32 = 0.9;
/// Fewest lines with detail (not one flat colour) a match must rest on.
/// Blank lines match each other at any shift, so they prove nothing.
const MIN_DETAILED_LINES: usize = 4;
/// A line counts as drawn once this many frames have followed the content
/// since it last changed. A capture that filled up or lost its place keeps
/// none of the newer lines at its ends.
const SETTLE_FRAMES: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Vertical,
    Horizontal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let bytes = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (bytes > 0 && rgba.len() == bytes).then_some(Self {
            width,
            height,
            rgba,
        })
    }

    fn transposed(&self) -> Self {
        let (width, height) = (self.width as usize, self.height as usize);
        let out = scroll::transpose_rgba(&self.rgba, width, height);
        Self {
            width: self.height,
            height: self.width,
            rgba: out,
        }
    }

    fn line(&self, index: usize) -> &[u8] {
        let len = self.width as usize * 4;
        &self.rgba[index * len..(index + 1) * len]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stitched {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Started,
    Still,
    /// The content moved `shift` lines (positive when it moved up or left,
    /// which is scrolling down or right) and `added` new lines were stitched.
    Moved {
        shift: i32,
        added: usize,
    },
    /// The frame could not be placed: the content moved too far since the
    /// last frame, or the frame is a different size. The last placed frame
    /// stays the reference, so scrolling back a little picks up again.
    Lost,
    Full,
}

#[derive(Clone)]
struct Signature {
    hashes: Vec<u64>,
    profiles: Vec<Profile>,
    detailed: Vec<bool>,
}

impl Signature {
    fn of(frame: &Frame) -> Self {
        let lines = frame.height as usize;
        let mut hashes = Vec::with_capacity(lines);
        let mut profiles = Vec::with_capacity(lines);
        let mut detailed = Vec::with_capacity(lines);
        let mut previous = &[][..];
        let mut summary = Default::default();
        for line in frame.rgba.chunks_exact(frame.width as usize * 4) {
            if line != previous {
                summary = scroll::describe_line(line);
                previous = line;
            }
            let (hash, profile, detail) = summary;
            hashes.push(hash);
            detailed.push(detail);
            profiles.push(profile);
        }
        Self {
            hashes,
            profiles,
            detailed,
        }
    }

    fn len(&self) -> usize {
        self.hashes.len()
    }
}

fn fixed_bands(prev: &Signature, cur: &Signature) -> (usize, usize) {
    let lines = prev.len();
    let top = prev
        .hashes
        .iter()
        .zip(&cur.hashes)
        .take_while(|(a, b)| a == b)
        .count();
    if top == lines {
        return (lines, 0);
    }
    let bottom = prev
        .hashes
        .iter()
        .rev()
        .zip(cur.hashes.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (top, bottom)
}

struct MovingEdges {
    last_body: Option<std::ops::Range<usize>>,
    first: usize,
    end: usize,
}

struct Search<'a> {
    prev: &'a Signature,
    cur: &'a Signature,
    start: usize,
    end: usize,
}

impl Search<'_> {
    fn moving(&self) -> usize {
        self.end - self.start
    }

    fn max_shift(&self) -> Option<usize> {
        let moving = self.moving();
        let overlap = MIN_OVERLAP_LINES.max(moving / MIN_OVERLAP_SHARE);
        moving.checked_sub(overlap).filter(|max| *max > 0)
    }

    fn overlap(&self, shift: i32) -> std::ops::Range<usize> {
        let start = (self.start as i64).max(self.start as i64 - shift as i64);
        let end = (self.end as i64).min(self.end as i64 - shift as i64);
        start.max(0) as usize..end.max(0) as usize
    }

    fn repaint_overlap(&self, shift: i32, moving: &mut MovingEdges) -> std::ops::Range<usize> {
        let mut overlap = self.overlap(shift);
        let aligned = |&i: &usize| {
            let j = (i as i64 + shift as i64) as usize;
            self.cur.detailed[i]
                && self.prev.detailed[j]
                && (self.cur.hashes[i] == self.prev.hashes[j] || self.line_close(i, j))
        };
        let moved = |i: usize| {
            let j = (i as i64 + shift as i64) as usize;
            self.cur.hashes[i] == self.prev.hashes[j] && self.cur.hashes[i] != self.prev.hashes[i]
        };
        // A late tile can fill the edge before the first matching row.
        // Carry exact evidence of movement through blank rows, but expire
        // it on unmatched detail in case a sticky toolbar just appeared.
        if shift > 0 {
            let first = overlap.clone().find(aligned).unwrap_or(overlap.end);
            overlap.start = first.min(moving.first.max(overlap.start));
            if self.cur.detailed[overlap.start..first].contains(&true) {
                moving.first = usize::MAX;
            }
            if first < overlap.end && moved(first) {
                moving.first = moving.first.min(first);
            }
        } else if shift < 0 {
            let end = overlap
                .clone()
                .rfind(aligned)
                .map_or(overlap.start, |i| i + 1);
            overlap.end = end.max(moving.end.min(overlap.end));
            if self.cur.detailed[end..overlap.end].contains(&true) {
                moving.end = 0;
            }
            if end > overlap.start && moved(end - 1) {
                moving.end = moving.end.max(end);
            }
        }
        overlap
    }

    fn previous_toolbar(&self, shift: i32, moving: &mut MovingEdges) -> std::ops::Range<usize> {
        if shift == 0 {
            return 0..0;
        }
        // A long gap may replace a toolbar, but never page content. Look for
        // the same pattern at the viewport edge, allowing its tint to change.
        let stable = |&j: &usize| {
            if self.prev.detailed[j] != self.cur.detailed[j] {
                return false;
            }
            let tint = i16::from(self.cur.profiles[j][0]) - i16::from(self.prev.profiles[j][0]);
            tint.unsigned_abs() <= 2 * LINE_TOLERANCE as u16
                && self.cur.profiles[j]
                    .iter()
                    .zip(self.prev.profiles[j])
                    .all(|(&a, b)| {
                        (i16::from(a) - i16::from(b)).abs_diff(tint) <= LINE_TOLERANCE as u16
                    })
        };
        let overlap = self.overlap(shift);
        let max = self.moving() / 5;
        let span = self.start..self.end;
        let first = self.start + span.clone().take(max + 1).take_while(stable).count();
        let end = self.end - span.rev().take(max + 1).take_while(stable).count();
        // Repeated cards can line up at the edge for a single step.
        let old = moving.last_body.replace(first..end).unwrap_or(first..end);
        let edge = if shift > 0 {
            end.max(old.end)..self.end
        } else {
            self.start..first.min(old.start)
        };
        let lines = edge.len();
        if !(MIN_DETAILED_LINES..=max).contains(&lines)
            || self.cur.detailed[edge]
                .iter()
                .filter(|&&detail| detail)
                .count()
                < MIN_DETAILED_LINES
        {
            return 0..0;
        }
        if shift > 0 {
            overlap.end - lines.min(overlap.len())..overlap.end
        } else {
            overlap.start..overlap.start + lines.min(overlap.len())
        }
    }

    fn exact_share(&self, shift: i32) -> f32 {
        let mut detailed = 0usize;
        let mut same = 0usize;
        for i in self.overlap(shift) {
            let j = (i as i64 + shift as i64) as usize;
            // Content standing still that differs only where the last frame
            // was blank is the browser painting what had scrolled in.
            if !self.cur.detailed[i] || (shift == 0 && !self.prev.detailed[j]) {
                continue;
            }
            detailed += 1;
            if self.cur.hashes[i] == self.prev.hashes[j] {
                same += 1;
            }
        }
        if detailed < MIN_DETAILED_LINES {
            return 0.;
        }
        same as f32 / detailed as f32
    }

    fn line_close(&self, i: usize, j: usize) -> bool {
        let worst = self.cur.profiles[i]
            .iter()
            .zip(&self.prev.profiles[j])
            .map(|(a, b)| a.abs_diff(*b) as u32)
            .max()
            .unwrap_or(0);
        worst <= LINE_TOLERANCE
    }

    fn line_share(&self, shift: i32) -> f32 {
        let mut detailed = 0usize;
        let mut close = 0usize;
        for i in self.overlap(shift) {
            if !self.cur.detailed[i] {
                continue;
            }
            detailed += 1;
            if self.line_close(i, (i as i64 + shift as i64) as usize) {
                close += 1;
            }
        }
        if detailed < MIN_DETAILED_LINES {
            return 0.;
        }
        close as f32 / detailed as f32
    }

    /// Whether every line with detail in both frames matches at `shift`.
    /// Tiles a browser has not painted yet are blank and left out.
    fn painted_lines_agree(&self, shift: i32) -> bool {
        let mut both = 0usize;
        for i in self.overlap(shift) {
            let j = (i as i64 + shift as i64) as usize;
            if !self.cur.detailed[i] || !self.prev.detailed[j] {
                continue;
            }
            if !self.line_close(i, j) {
                return false;
            }
            both += 1;
        }
        both >= MIN_DETAILED_LINES
    }

    fn detailed_lines(&self, shift: i32) -> usize {
        self.overlap(shift)
            .filter(|&i| self.cur.detailed[i])
            .count()
    }

    fn profile_error(&self, shift: i32, step: usize) -> f32 {
        let range = self.overlap(shift);
        if range.is_empty() {
            return f32::MAX;
        }
        let j = (range.start as i64 + shift as i64) as usize;
        scroll::profile_error(
            &self.prev.profiles[j..j + range.len()],
            &self.cur.profiles[range],
            step,
        )
    }

    /// How far each line found exactly once in both frames moved.
    fn unique_shifts(&self) -> Vec<i64> {
        self.unique_shifts_by(|signature, i| signature.hashes[i])
    }

    fn unique_shifts_by(&self, key: impl Fn(&Signature, usize) -> u64) -> Vec<i64> {
        let unique = |signature: &Signature| {
            let mut lines: Vec<(u64, usize)> = (self.start..self.end)
                .map(|i| (key(signature, i), i))
                .collect();
            lines.sort_unstable();
            let mut unique = Vec::with_capacity(lines.len());
            let mut i = 0;
            while i < lines.len() {
                let mut j = i + 1;
                while j < lines.len() && lines[j].0 == lines[i].0 {
                    j += 1;
                }
                if j == i + 1 {
                    unique.push(lines[i]);
                }
                i = j;
            }
            unique
        };
        let prev = unique(self.prev);
        let cur = unique(self.cur);
        let mut shifts = Vec::new();
        let (mut a, mut b) = (0, 0);
        while a < prev.len() && b < cur.len() {
            match prev[a].0.cmp(&cur[b].0) {
                Ordering::Less => a += 1,
                Ordering::Greater => b += 1,
                Ordering::Equal => {
                    shifts.push(prev[a].1 as i64 - cur[b].1 as i64);
                    a += 1;
                    b += 1;
                }
            }
        }
        shifts
    }

    fn votes(shifts: &[i64], max_shift: usize) -> Vec<(i32, u32)> {
        let mut tally = vec![0u32; max_shift * 2 + 1];
        for &shift in shifts {
            if shift.unsigned_abs() as usize <= max_shift {
                tally[(shift + max_shift as i64) as usize] += 1;
            }
        }
        let mut votes: Vec<(i32, u32)> = tally
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .map(|(index, count)| (index as i32 - max_shift as i32, *count))
            .collect();
        votes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.abs().cmp(&b.0.abs())));
        votes
    }

    /// The numbers [`Search::find`] decided on, for a lost frame's trace.
    fn explain(&self, hint: i32) -> String {
        let Some(max_shift) = self.max_shift() else {
            return format!("moving {} lines: too few to search", self.moving());
        };
        let shifts = self.unique_shifts();
        let mut counts: Vec<(i64, usize)> = Vec::new();
        for &shift in &shifts {
            match counts.iter_mut().find(|(at, _)| *at == shift) {
                Some((_, count)) => *count += 1,
                None => counts.push((shift, 1)),
            }
        }
        counts.sort_by_key(|a| std::cmp::Reverse(a.1));
        let unique: Vec<String> = counts
            .iter()
            .take(4)
            .map(|(shift, count)| format!("{shift}x{count}"))
            .collect();
        let candidates: Vec<String> = Self::votes(&shifts, max_shift)
            .iter()
            .take(3)
            .map(|&(shift, _)| shift)
            .chain(std::iter::once(hint))
            .map(|shift| {
                format!(
                    "{shift}: exact {:.2} lines {:.2} profile {:.1}",
                    self.exact_share(shift),
                    self.line_share(shift),
                    self.profile_error(shift, 1)
                )
            })
            .collect();
        format!(
            "moving {}..{} max {max_shift} hint {hint} unique {} [{}] | {}",
            self.start,
            self.end,
            shifts.len(),
            unique.join(" "),
            candidates.join(" | ")
        )
    }

    fn match_through_changing_edges(&self, max_shift: usize, exact: &[i64]) -> Option<i32> {
        // A translucent header can dominate the mean error even when every
        // body row lines up. Only discount the edges after distinctive rows
        // agree on a shift despite subpixel repaints.
        let shifts = self.unique_shifts_by(|signature, i| {
            hash_line(&signature.profiles[i].map(|value| value / LINE_TOLERANCE as u8))
        });
        let (shift, votes) = *Self::votes(&shifts, max_shift).first()?;
        let overlap = self.overlap(shift).len();
        let conflicts = exact
            .iter()
            .filter(|&&s| s != 0 && s != i64::from(shift))
            .count();
        if shift == 0
            || (votes as usize) < MIN_DETAILED_LINES.max(overlap / 32)
            || votes as usize * 2 <= shifts.len()
            || conflicts * 3 > votes as usize
        {
            return None;
        }

        // A fixed toolbar takes up more of a short overlap, especially on
        // sparse pages. Check the body alone, keeping at least half the overlap.
        let edge = (self.moving() / 10).min(overlap / 4);
        let body = Search {
            start: self.start + edge,
            end: self.end - edge,
            ..*self
        };
        if body.profile_error(shift, 1) > 1. || body.line_share(shift) < 0.98 {
            return None;
        }
        // A moving banner can supply every vote over a stationary, repeating list.
        let moved = body
            .overlap(shift)
            .filter(|&i| {
                self.cur.detailed[i]
                    && !self.line_close(i, i)
                    && self.line_close(i, (i as i64 + shift as i64) as usize)
            })
            .take(MIN_DETAILED_LINES)
            .count();
        (moved == MIN_DETAILED_LINES).then_some(shift)
    }

    fn match_scrolling_pane(&self, max_shift: usize) -> Option<i32> {
        const STRIP: usize = 4;
        const SAMPLE_GAP: usize = 3;
        if self.moving() < self.prev.len() / 4 {
            return None;
        }
        let mut shifts = Vec::new();
        let rows = Self {
            end: self.end.checked_sub(SAMPLE_GAP)?,
            ..*self
        };
        for x in (0..scroll::PROFILE_BINS).step_by(STRIP) {
            let active = (rows.start..rows.end)
                .filter(|&i| {
                    (x..x + STRIP).any(|k| {
                        self.prev.profiles[i][k].abs_diff(self.cur.profiles[i][k])
                            > LINE_TOLERANCE as u8
                    })
                })
                .take(MIN_MOVING_LINES)
                .count();
            if active < MIN_MOVING_LINES {
                continue;
            }
            // A fixed sidebar changes every whole-row hash after alignment.
            // Pair nearby rows within each strip so repeated text baselines
            // and long runs of flat colour cannot propose a shift.
            shifts.extend(
                rows.unique_shifts_by(|sig, i| {
                    let mut key = [0; STRIP * 2];
                    key[..STRIP].copy_from_slice(&sig.profiles[i][x..x + STRIP]);
                    key[STRIP..].copy_from_slice(&sig.profiles[i + SAMPLE_GAP][x..x + STRIP]);
                    u64::from_le_bytes(key.map(|v| v / 4))
                })
                .into_iter()
                .filter(|&shift| shift != 0),
            );
        }
        let (shift, votes) = *Self::votes(&shifts, max_shift).first()?;
        let overlap = self.overlap(shift);
        if (votes as usize) < MIN_DETAILED_LINES.max(overlap.len() / 64)
            || votes as usize * 2 <= shifts.len()
        {
            return None;
        }
        let edge = (self.moving() / 10).min(overlap.len() / 4);
        let body = overlap.start + edge..overlap.end - edge;
        let mut changed = 0;
        let mut aligned = 0;
        let mut columns = 0u32;
        let mut first = body.end;
        let mut last = body.start;
        for i in body.clone().step_by((body.len() / 256).max(1)) {
            let j = (i as i64 + shift as i64) as usize;
            for (x, &value) in self.cur.profiles[i].iter().enumerate() {
                if value.abs_diff(self.prev.profiles[i][x]) <= LINE_TOLERANCE as u8 {
                    continue;
                }
                changed += 1;
                if value.abs_diff(self.prev.profiles[j][x]) <= 3 {
                    aligned += 1;
                    columns |= 1 << x;
                    first = first.min(i);
                    last = i;
                }
            }
        }
        let span = (self.prev.len() / 5)
            .min(body.len() / 2)
            .max(body.len() / 4);
        (aligned >= MIN_MOVING_LINES
            && aligned * 3 >= changed * 2
            && columns.count_ones() >= STRIP as u32
            && last.saturating_sub(first) >= span)
            .then_some(shift)
    }

    fn find(&self, hint: i32) -> Option<i32> {
        let max_shift = self.max_shift()?;
        let shifts = self.unique_shifts();
        let votes = Self::votes(&shifts, max_shift);
        let mut candidates: Vec<i32> = votes.iter().take(4).map(|(shift, _)| *shift).collect();
        // The last scroll is a candidate no line unique to both frames backs.
        // Repeated cards line up on other cards there after a jump past the
        // search range, so it needs no such line moved elsewhere, and every
        // line painted in both frames to agree.
        if hint.unsigned_abs() as usize <= max_shift
            && !candidates.contains(&hint)
            && shifts.is_empty()
            && self.painted_lines_agree(hint)
        {
            candidates.push(hint);
        }
        let best = candidates
            .iter()
            .map(|&shift| (shift, self.exact_share(shift)))
            .filter(|(_, share)| *share >= MIN_EXACT_SHARE)
            .max_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| (b.0 - hint).abs().cmp(&(a.0 - hint).abs()))
            });
        if let Some((shift, _)) = best {
            return Some(shift);
        }

        let moving = self.moving();
        let mut scored: Vec<(i32, f32)> = (-(max_shift as i32)..=max_shift as i32)
            .map(|shift| {
                let overlap = moving - shift.unsigned_abs() as usize;
                let step = (overlap / PROFILE_SEARCH_SAMPLES).max(1);
                (shift, self.profile_error(shift, step))
            })
            .collect();
        scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
        let lowest = scored.first()?.1;
        scored
            .iter()
            .take(8)
            .filter(|(_, error)| *error <= lowest + PROFILE_TOLERANCE)
            .filter(|(shift, _)| self.detailed_lines(*shift) >= MIN_DETAILED_LINES)
            .map(|&(shift, _)| (shift, self.profile_error(shift, 1)))
            .filter(|(_, error)| *error <= PROFILE_TOLERANCE)
            .filter(|(shift, _)| self.line_share(*shift) >= MIN_LINE_SHARE)
            .min_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| (a.0 - hint).abs().cmp(&(b.0 - hint).abs()))
                    .then_with(|| a.0.abs().cmp(&b.0.abs()))
            })
            .map(|(shift, _)| shift)
            .or_else(|| self.match_through_changing_edges(max_shift, &shifts))
            .or_else(|| self.match_scrolling_pane(max_shift))
    }
}

#[derive(Clone, Copy)]
struct CapturedLine {
    hash: u64,
    changed: u32,
    edge_distance: u16,
    blank: bool,
}

impl CapturedLine {
    fn new(frame: &Frame, i: usize, hash: u64, changed: u32, blank: bool) -> Self {
        let distance = i.min(frame.height as usize - 1 - i);
        Self {
            hash,
            changed,
            edge_distance: distance.min(u16::MAX as usize) as u16,
            blank,
        }
    }
}

struct Canvas {
    line_bytes: usize,
    below: Vec<u8>,
    above: Vec<u8>,
    below_lines: Vec<CapturedLine>,
    above_lines: Vec<CapturedLine>,
    anchor: i64,
}

impl Canvas {
    fn new(line_pixels: usize, anchor: i64) -> Self {
        Self {
            line_bytes: line_pixels * 3,
            below: Vec::new(),
            above: Vec::new(),
            below_lines: Vec::new(),
            above_lines: Vec::new(),
            anchor,
        }
    }

    fn top(&self) -> i64 {
        self.anchor - (self.above.len() / self.line_bytes) as i64
    }

    fn bottom(&self) -> i64 {
        self.anchor + (self.below.len() / self.line_bytes) as i64
    }

    fn lines(&self) -> usize {
        (self.below.len() + self.above.len()) / self.line_bytes
    }

    fn ends(&self) -> (usize, usize) {
        (self.below_lines.len(), self.above_lines.len())
    }

    fn truncate(&mut self, (below, above): (usize, usize)) {
        self.below.truncate(below * self.line_bytes);
        self.below_lines.truncate(below);
        self.above.truncate(above * self.line_bytes);
        self.above_lines.truncate(above);
    }

    fn push_below(&mut self, line: &[u8], source: CapturedLine) {
        push_rgb(&mut self.below, line);
        self.below_lines.push(source);
    }

    fn push_above(&mut self, line: &[u8], source: CapturedLine) {
        push_rgb(&mut self.above, line);
        self.above_lines.push(source);
    }

    fn refresh(
        &mut self,
        at: i64,
        line: &[u8],
        source: CapturedLine,
        previous: Option<u64>,
        interior: bool,
        toolbar: bool,
    ) -> bool {
        let (pixels, lines, index) = if at >= self.anchor {
            (
                &mut self.below,
                &mut self.below_lines,
                (at - self.anchor) as usize,
            )
        } else {
            (
                &mut self.above,
                &mut self.above_lines,
                (self.anchor - 1 - at) as usize,
            )
        };
        let Some(stored) = lines.get_mut(index) else {
            return false;
        };
        // Translucent toolbars change on every scroll, so their rows cannot be
        // identified by hash. Join overlapping frames where both are farthest
        // from the edges, without locking in a tile that still needs painting.
        if stored.hash == source.hash {
            stored.edge_distance = stored.edge_distance.max(source.edge_distance);
            return false;
        }
        let confirmed = previous == Some(stored.hash);
        let repainted = (stored.blank || interior) && confirmed;
        if (source.edge_distance < stored.edge_distance && !repainted)
            || (source.blank && !stored.blank && !(toolbar && confirmed))
        {
            return false;
        }
        *stored = source;
        let out = &mut pixels[index * self.line_bytes..(index + 1) * self.line_bytes];
        scroll::copy_rgb(out, line);
        true
    }

    /// Line `index` (top to bottom) has not changed for [`SETTLE_FRAMES`]
    /// followed frames.
    fn settled(&self, index: usize, followed: u32) -> bool {
        let above = self.above_lines.len();
        let changed = if index < above {
            self.above_lines[above - 1 - index].changed
        } else {
            self.below_lines[index - above].changed
        };
        changed == 0 || changed.saturating_add(SETTLE_FRAMES) <= followed
    }

    fn line(&self, index: usize) -> &[u8] {
        let above = self.above.len() / self.line_bytes;
        if index < above {
            let i = above - 1 - index;
            &self.above[i * self.line_bytes..(i + 1) * self.line_bytes]
        } else {
            let i = index - above;
            &self.below[i * self.line_bytes..(i + 1) * self.line_bytes]
        }
    }
}

/// Lines of `start..end` in a long run of one flat colour: how a browser
/// shows content it has not painted yet, including content already captured
/// when scrolling back over it. Short flat runs are the page's own gaps.
/// Indexed by frame line.
fn unpainted_lines(signature: &Signature, start: usize, end: usize) -> Vec<bool> {
    let least = ((end - start) / 4).max(4 * MIN_MOVING_LINES);
    let mut unpainted = vec![false; signature.hashes.len()];
    let mut i = start;
    while i < end {
        let run_start = i;
        while i < end
            && !signature.detailed[i]
            && signature.hashes[i] == signature.hashes[run_start]
        {
            i += 1;
        }
        if i - run_start >= least {
            unpainted[run_start..i].fill(true);
        }
        i = i.max(run_start + 1);
    }
    unpainted
}

#[derive(Clone)]
struct Placed {
    frame: std::sync::Arc<Frame>,
    position: i64,
}

#[derive(Default)]
struct FixedSides {
    unchanged: Vec<bool>,
    sides: [Option<FixedSide>; 2],
}

struct FixedSide {
    columns: std::ops::Range<usize>,
    split: usize,
}

impl FixedSides {
    fn observe(&mut self, prev: &Frame, frame: &Frame, body: std::ops::Range<usize>) {
        let width = frame.width as usize;
        self.unchanged.resize(width, true);
        let mut active: Vec<usize> = self
            .unchanged
            .chunks(32)
            .enumerate()
            .filter_map(|(block, flags)| flags.contains(&true).then_some(block))
            .collect();
        for y in body.clone() {
            if active.is_empty() {
                break;
            }
            let prev_line = prev.line(y);
            let frame_line = frame.line(y);
            let mut kept = 0;
            for i in 0..active.len() {
                let block = active[i];
                let start_col = block * 32;
                let end_col = (start_col + 32).min(width);
                let flags = &mut self.unchanged[start_col..end_col];
                let start = start_col * 4;
                let end = end_col * 4;
                let before = &prev_line[start..end];
                let after = &frame_line[start..end];
                if before != after
                    && before
                        .iter()
                        .zip(after)
                        .fold(0u8, |d, (a, b)| d.max(a.abs_diff(*b)))
                        > 1
                {
                    for (fixed, (a, b)) in flags.iter_mut().zip(
                        before
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(after.as_chunks::<4>().0),
                    ) {
                        if *fixed && a[..3].iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 1) {
                            *fixed = false;
                        }
                    }
                    if !flags.contains(&true) {
                        continue;
                    }
                }
                active[kept] = block;
                kept += 1;
            }
            active.truncate(kept);
        }

        let mut ranges = [0..0, 0..0];
        let mut x = 0;
        while x < width {
            let first = x;
            while x < width && self.unchanged[x] {
                x += 1;
            }
            let span = first..x;
            if first <= width / 16 && span.len() > ranges[0].len() {
                ranges[0] = span.clone();
            }
            if x >= width - width / 16 && span.len() > ranges[1].len() {
                ranges[1] = span;
            }
            x += 1;
        }
        let inset = body.len() / 5;
        let body = body.start + inset..body.end - inset;
        for (side, columns) in self.sides.iter_mut().zip(ranges) {
            if columns.len() < 4 || columns.len() == width {
                *side = None;
                continue;
            }
            if side
                .as_ref()
                .is_some_and(|old| old.columns == columns && body.contains(&old.split))
            {
                continue;
            }
            let bytes = columns.start * 4..columns.end * 4;
            let mut split = body.start;
            let mut run = 1;
            let mut longest = 1;
            for y in body.start + 1..body.end {
                if prev.line(y)[bytes.clone()] == prev.line(y - 1)[bytes.clone()] {
                    run += 1;
                    if run >= longest {
                        split = y;
                        longest = run;
                    }
                } else {
                    run = 1;
                }
            }
            *side = Some(FixedSide { columns, split });
        }
    }
}

impl FixedSide {
    fn line<'a>(&self, source: &'a Frame, y: usize, growth: usize) -> &'a [u8] {
        source.line(if y <= self.split {
            y
        } else {
            y.saturating_sub(growth).max(self.split)
        })
    }
}

pub struct Stitcher {
    fixed_sides: FixedSides,
    axis: Axis,
    max_bytes: usize,
    prev: Option<(std::sync::Arc<Frame>, Signature)>,
    position: i64,
    bands: Option<(usize, usize)>,
    moving_edges: MovingEdges,
    canvas: Option<Canvas>,
    topmost: Option<Placed>,
    deepest: Option<Placed>,
    last_shift: i32,
    full: bool,
    keep_tail: bool,
    /// Frames placed against the content (not lost), the clock lines settle by.
    followed: u32,
    identical: u32,
    /// The last frame was lost: lines it could not confirm stay out.
    lost: bool,
    repaired: bool,
    repainted: bool,
    drew_blank: bool,
    /// Set by [`Stitcher::trace`]: why the last lost frame found no shift.
    trace: Option<Option<String>>,
    /// The last frame pushed, whatever became of it.
    latest: Option<Signature>,
    too_fast: bool,
}

impl Stitcher {
    /// `max_bytes` caps the RGB result, header and footer included; past it
    /// frames add nothing.
    pub fn new(axis: Axis, max_bytes: usize) -> Self {
        Self {
            axis,
            max_bytes,
            prev: None,
            position: 0,
            bands: None,
            moving_edges: MovingEdges {
                last_body: None,
                first: usize::MAX,
                end: 0,
            },
            canvas: None,
            topmost: None,
            deepest: None,
            last_shift: 0,
            full: false,
            keep_tail: false,
            fixed_sides: FixedSides::default(),
            followed: 0,
            identical: 0,
            lost: false,
            repaired: false,
            repainted: false,
            drew_blank: false,
            trace: None,
            latest: None,
            too_fast: false,
        }
    }

    pub fn axis(&self) -> Axis {
        self.axis
    }

    pub fn is_full(&self) -> bool {
        self.full
    }

    /// The last frame was lost because the content moved too far since the
    /// one before it, rather than being away from where the capture is.
    pub fn too_fast(&self) -> bool {
        self.too_fast
    }

    /// Keeps why each lost frame found no shift, for [`Stitcher::take_trace`].
    pub fn trace(&mut self) {
        self.trace = Some(None);
    }

    pub fn take_trace(&mut self) -> Option<String> {
        self.trace.as_mut()?.take()
    }

    /// Whether lines already stitched were redrawn since the last call.
    pub fn take_repaired(&mut self) -> bool {
        std::mem::take(&mut self.repaired)
    }

    /// The last frame redrew lines already stitched.
    pub fn repainted(&self) -> bool {
        self.repainted
    }

    /// Most of the lines the last frame added are one blank run: content a
    /// browser has not drawn yet, rather than the gaps of a page.
    pub fn drew_blank(&self) -> bool {
        self.drew_blank
    }

    pub fn length(&self) -> usize {
        let mut length = 0;
        self.for_each_line(|_| length += 1);
        length
    }

    pub fn bytes(&self) -> usize {
        self.length() * self.line_pixels() * 3
    }

    fn line_pixels(&self) -> usize {
        self.prev
            .as_ref()
            .map_or(0, |(frame, _)| frame.width as usize)
    }

    pub fn push(&mut self, frame: Frame) -> Step {
        let frame = match self.axis {
            Axis::Vertical => frame,
            Axis::Horizontal => frame.transposed(),
        };
        self.push_oriented(frame)
    }

    fn push_oriented(&mut self, frame: Frame) -> Step {
        self.repainted = false;
        self.drew_blank = false;
        let step = self.place(frame, None);
        self.lost = step == Step::Lost;
        if !self.lost {
            self.followed = self.followed.saturating_add(1);
        }
        step
    }

    fn place(&mut self, frame: Frame, expected_max: Option<i32>) -> Step {
        self.too_fast = false;
        if !self.lost && self.prev.as_ref().is_some_and(|(prev, _)| **prev == frame) {
            self.identical = self.identical.saturating_add(1);
            return Step::Still;
        }
        let signature = Signature::of(&frame);
        let frame = std::sync::Arc::new(frame);

        let Some((prev, prev_signature)) = &self.prev else {
            self.latest = Some(signature.clone());
            self.prev = Some((frame, signature));
            return Step::Started;
        };
        // A frame of another size is never kept: later frames are searched
        // against the latest one, line for line.
        if prev.width != frame.width || prev.height != frame.height {
            return Step::Lost;
        }
        let latest = if expected_max.is_none() {
            self.latest.replace(signature.clone())
        } else {
            None
        };

        let lines = frame.height as usize;
        let (top, bottom) = fixed_bands(prev_signature, &signature);
        if top == lines || lines.saturating_sub(top + bottom) < MIN_MOVING_LINES {
            self.refresh_still(&frame, &signature);
            self.prev = Some((frame, signature));
            return Step::Still;
        }
        // Match only the part that moves; once the bands are known, never
        // let a frame's coincidentally equal edges widen them.
        let (header, footer) = match self.bands {
            Some((header, footer)) => (header.min(top), footer.min(bottom)),
            None => (top, bottom),
        };
        let search = Search {
            prev: prev_signature,
            cur: &signature,
            start: header,
            end: lines - footer,
        };
        let Some(shift) = search.find(self.last_shift) else {
            if let Some(trace) = self.trace.as_mut() {
                *trace = Some(search.explain(self.last_shift));
            }
            if expected_max.is_some() {
                return Step::Lost;
            }
            // Lost against the last placed frame. Too fast only while this
            // frame cannot be followed from the one before it either: once
            // the content stops or slows down, it can, even before it is
            // back within reach of the capture.
            self.too_fast = latest.is_none_or(|latest| {
                if latest.len() != signature.len() {
                    return true;
                }
                let (top, bottom) = fixed_bands(&latest, &signature);
                let still = top == lines || lines.saturating_sub(top + bottom) < MIN_MOVING_LINES;
                !still
                    && Search {
                        prev: &latest,
                        cur: &signature,
                        start: header,
                        end: lines - footer,
                    }
                    .find(self.last_shift)
                    .is_none()
            });
            return Step::Lost;
        };
        let shift = if shift == 0 && expected_max.is_some() {
            search
                .max_shift()
                .and_then(|max| search.match_scrolling_pane(max))
                .unwrap_or(0)
        } else {
            shift
        };
        if shift == 0 {
            self.refresh_still(&frame, &signature);
            self.prev = Some((frame, signature));
            return Step::Still;
        }

        if let Some(max) = expected_max {
            let changed = lines - top - bottom;
            if !(1..=max).contains(&shift) || changed < lines / 4 {
                if let Some(trace) = self.trace.as_mut() {
                    *trace = Some(format!(
                        "unverified shift {shift} max {max}, changed {changed}/{lines}"
                    ));
                }
                return Step::Lost;
            }
            let capacity = self.max_bytes / (frame.width as usize * 3);
            if self
                .length()
                .saturating_add(shift as usize)
                .saturating_add(lines)
                > capacity
            {
                self.full = true;
                self.keep_tail = true;
                return Step::Full;
            }
        }
        self.fixed_sides
            .observe(prev, &frame, header..lines - footer);
        if self.canvas.is_none() {
            let mut canvas = Canvas::new(prev.width as usize, header as i64);
            let blank = unpainted_lines(prev_signature, header, lines - footer);
            for (i, &is_blank) in blank.iter().enumerate().take(lines - footer).skip(header) {
                canvas.push_below(
                    prev.line(i),
                    CapturedLine::new(prev, i, prev_signature.hashes[i], 0, is_blank),
                );
            }
            self.canvas = Some(canvas);
            self.topmost = Some(Placed {
                frame: prev.clone(),
                position: self.position,
            });
            self.deepest = Some(Placed {
                frame: prev.clone(),
                position: self.position,
            });
        }
        self.release_bands(header, lines - footer);
        self.bands = Some((header, footer));
        self.last_shift = shift;
        self.position += shift as i64;

        let blank = unpainted_lines(&signature, header, lines - footer);
        self.refresh(&frame, &signature, &blank, header, lines - footer, shift);
        let added = self.extend(&frame, &signature, &blank, header, lines - footer);
        let end = lines - footer;
        let new_lines = if shift > 0 {
            end.saturating_sub(added).max(header)..end
        } else {
            header..(header + added).min(end)
        };
        let blank_run = new_lines
            .map(|i| !signature.detailed[i])
            .fold((0usize, 0usize), |(run, best), blank| {
                let run = if blank { run + 1 } else { 0 };
                (run, best.max(run))
            })
            .1;
        self.drew_blank = added >= MIN_MOVING_LINES && blank_run * 2 >= added;
        self.prev = Some((frame, signature));
        if self.full {
            return Step::Full;
        }
        Step::Moved { shift, added }
    }

    /// Bands that turn out narrower than first measured (blank lines that
    /// only looked fixed) give their lines to the canvas, from the frames
    /// that supply the header and footer, so nothing they showed is lost.
    fn release_bands(&mut self, start: usize, end: usize) {
        let followed = self.followed + 1;
        let (Some(canvas), Some(top), Some(deep)) =
            (self.canvas.as_mut(), &self.topmost, &self.deepest)
        else {
            return;
        };
        let header = (canvas.top() - top.position).clamp(0, top.frame.height as i64) as usize;
        for i in (start.min(header)..header).rev() {
            canvas.push_above(
                top.frame.line(i),
                CapturedLine::new(&top.frame, i, hash_line(top.frame.line(i)), followed, false),
            );
        }
        let footer = (canvas.bottom() - deep.position).clamp(0, deep.frame.height as i64) as usize;
        for i in footer..end.max(footer).min(deep.frame.height as usize) {
            canvas.push_below(
                deep.frame.line(i),
                CapturedLine::new(
                    &deep.frame,
                    i,
                    hash_line(deep.frame.line(i)),
                    followed,
                    false,
                ),
            );
        }
    }

    fn refresh(
        &mut self,
        frame: &Frame,
        signature: &Signature,
        blank: &[bool],
        start: usize,
        end: usize,
        shift: i32,
    ) {
        let Some((_, previous)) = &self.prev else {
            return;
        };
        let search = Search {
            prev: previous,
            cur: signature,
            start,
            end,
        };
        let repair = search.repaint_overlap(shift, &mut self.moving_edges);
        let toolbar = search.previous_toolbar(shift, &mut self.moving_edges);
        // Short or inset placeholders aren't blank lines. Trust a repaint
        // between exact matches on both sides, clear of changing edge bars.
        let matched = |&i: &usize| {
            signature.detailed[i]
                && signature.hashes[i] == previous.hashes[(i as i64 + shift as i64) as usize]
                && (shift == 0 || !search.line_close(i, i))
        };
        let interior = repair.clone().find(matched).unwrap_or(repair.end)
            ..repair.clone().rfind(matched).unwrap_or(repair.start);
        let followed = self.followed + 1;
        let position = self.position;
        let Some(canvas) = self.canvas.as_mut() else {
            return;
        };
        let (top, bottom) = (canvas.top(), canvas.bottom());
        for (i, &is_blank) in blank.iter().enumerate().take(end).skip(start) {
            let at = position + i as i64;
            if at >= top
                && at < bottom
                && canvas.refresh(
                    at,
                    frame.line(i),
                    CapturedLine::new(frame, i, signature.hashes[i], followed, is_blank),
                    repair
                        .contains(&i)
                        .then(|| previous.hashes[(i as i64 + shift as i64) as usize]),
                    interior.contains(&i),
                    toolbar.contains(&i),
                )
            {
                self.repaired = true;
                self.repainted = true;
            }
        }
    }

    fn refresh_still(&mut self, frame: &Frame, signature: &Signature) {
        if let Some((header, footer)) = self.bands {
            let end = (frame.height as usize).saturating_sub(footer);
            let start = header.min(end);
            if let Some((prev, _)) = &self.prev {
                self.fixed_sides.observe(prev, frame, start..end);
            }
            let blank = unpainted_lines(signature, start, end);
            self.refresh(frame, signature, &blank, start, end, 0);
        }
    }

    fn extend(
        &mut self,
        frame: &std::sync::Arc<Frame>,
        signature: &Signature,
        blank: &[bool],
        start: usize,
        end: usize,
    ) -> usize {
        let Some(canvas) = self.canvas.as_mut() else {
            return 0;
        };
        if self.full {
            return 0;
        }
        let line_bytes = canvas.line_bytes;
        let reserve = frame.height as usize;
        let followed = self.followed + 1;
        let before = canvas.ends();
        let (deepest, topmost) = (self.deepest.clone(), self.topmost.clone());
        let mut added = 0;

        let first = self.position + start as i64;
        let last = self.position + end as i64;
        if last > canvas.bottom() {
            let from = (canvas.bottom() - self.position).max(start as i64) as usize;
            for (i, &is_blank) in blank.iter().enumerate().take(end).skip(from) {
                if (canvas.lines() + 1 + reserve) * line_bytes > self.max_bytes {
                    self.full = true;
                    break;
                }
                canvas.push_below(
                    frame.line(i),
                    CapturedLine::new(frame, i, signature.hashes[i], followed, is_blank),
                );
                added += 1;
            }
            self.deepest = Some(Placed {
                frame: frame.clone(),
                position: self.position,
            });
        }
        if first < canvas.top() {
            let to = (canvas.top() - self.position).min(end as i64) as usize;
            for (i, &is_blank) in blank.iter().enumerate().take(to).skip(start).rev() {
                if (canvas.lines() + 1 + reserve) * line_bytes > self.max_bytes {
                    self.full = true;
                    break;
                }
                canvas.push_above(
                    frame.line(i),
                    CapturedLine::new(frame, i, signature.hashes[i], followed, is_blank),
                );
                added += 1;
            }
            self.topmost = Some(Placed {
                frame: frame.clone(),
                position: self.position,
            });
        }
        if self.full {
            // The frame that reached the limit gives nothing: the image ends
            // at the last frame stitched whole.
            canvas.truncate(before);
            self.deepest = deepest;
            self.topmost = topmost;
            return 0;
        }
        added
    }

    fn for_each_line(&self, mut visit: impl FnMut(LineRef<'_>)) {
        let Some(canvas) = &self.canvas else {
            if let Some((frame, _)) = &self.prev {
                for i in 0..frame.height as usize {
                    visit(LineRef::Rgba(frame.line(i)));
                }
            }
            return;
        };
        // The outermost frames give only their fixed header and footer: a
        // capture that filled up mid-frame never stitched the rest of them.
        let (header_band, footer_band) = self.bands.unwrap_or((0, 0));
        if let Some(top) = &self.topmost {
            let header = (canvas.top() - top.position)
                .clamp(0, top.frame.height as i64)
                .min(header_band as i64) as usize;
            for i in 0..header {
                visit(LineRef::Rgba(top.frame.line(i)));
            }
        }
        // A browser paints content that scrolled in a few frames late. Once
        // full or lost, no later frame will redraw the newest lines at either
        // end, so those that had not settled are left out.
        let (mut first, mut last) = (0, canvas.lines());
        if (self.full || self.lost) && !self.keep_tail {
            while last > first && !canvas.settled(last - 1, self.followed) {
                last -= 1;
            }
            while first < last && !canvas.settled(first, self.followed) {
                first += 1;
            }
        }
        for i in first..last {
            visit(LineRef::Rgb(canvas.line(i)));
        }
        if let Some(deep) = &self.deepest {
            let height = deep.frame.height as usize;
            let from = ((canvas.bottom() - deep.position).clamp(0, height as i64) as usize)
                .max(height.saturating_sub(footer_band));
            for i in from..height {
                visit(LineRef::Rgba(deep.frame.line(i)));
            }
        }
    }

    fn restore_sides(&self, rgb: &mut [u8]) {
        let Some(top) = &self.topmost else {
            return;
        };
        let width = top.frame.width as usize;
        let growth = (rgb.len() / (width * 3)).saturating_sub(top.frame.height as usize);
        if growth == 0 {
            return;
        }
        for side in self.fixed_sides.sides.iter().flatten() {
            let src = side.columns.start * 4..side.columns.end * 4;
            let dst = side.columns.start * 3..side.columns.end * 3;
            for (y, line) in rgb.chunks_exact_mut(width * 3).enumerate() {
                let row = side.line(&top.frame, y, growth);
                scroll::copy_rgb(&mut line[dst.clone()], &row[src.clone()]);
            }
        }
    }

    pub fn finish(&self) -> Option<Stitched> {
        let width = self.line_pixels();
        if width == 0 {
            return None;
        }
        let mut rgb = Vec::with_capacity(self.bytes());
        self.for_each_line(|line| match line {
            LineRef::Rgb(line) => rgb.extend_from_slice(line),
            LineRef::Rgba(line) => push_rgb(&mut rgb, line),
        });
        self.restore_sides(&mut rgb);
        let lines = rgb.len() / (width * 3);
        let stitched = Stitched {
            width: width as u32,
            height: lines as u32,
            rgb,
        };
        Some(match self.axis {
            Axis::Vertical => stitched,
            Axis::Horizontal => transpose_rgb(&stitched),
        })
    }

    pub fn preview(&self, max_width: u32, max_height: u32) -> Option<(u32, u32, Vec<u8>)> {
        let line_pixels = self.line_pixels();
        let length = self.length();
        if line_pixels == 0 || length == 0 || max_width == 0 || max_height == 0 {
            return None;
        }
        let (max_along, max_across) = match self.axis {
            Axis::Vertical => (max_width, max_height),
            Axis::Horizontal => (max_height, max_width),
        };
        let scale = (max_along as f64 / line_pixels as f64)
            .min(max_across as f64 / length as f64)
            .min(1.0);
        let along = ((line_pixels as f64 * scale) as usize).max(1);
        let across = ((length - 1) as f64 * scale) as usize + 1;

        let columns: Vec<usize> = (0..along)
            .map(|x| (((x as f64 + 0.5) / scale) as usize).min(line_pixels - 1))
            .collect();
        let mut small = vec![0u8; along * across * 4];
        let sides: Vec<_> = self
            .fixed_sides
            .sides
            .iter()
            .flatten()
            .map(|side| {
                let start = columns.partition_point(|&x| x < side.columns.start);
                let end = columns.partition_point(|&x| x < side.columns.end);
                (side, start..end)
            })
            .collect();
        let mut index = 0usize;
        self.for_each_line(|line| {
            let row = ((index as f64 * scale) as usize).min(across - 1);
            index += 1;
            if index > 1 && ((index - 2) as f64 * scale) as usize == row {
                return;
            }
            let out = &mut small[row * along * 4..(row + 1) * along * 4];
            match line {
                LineRef::Rgb(line) => scroll::sample_row(out, line, 3, &columns),
                LineRef::Rgba(line) => scroll::sample_row(out, line, 4, &columns),
            }
            if let Some(top) = &self.topmost
                && length > top.frame.height as usize
            {
                let growth = length - top.frame.height as usize;
                for (side, range) in &sides {
                    let row = side.line(&top.frame, index - 1, growth);
                    scroll::sample_row(
                        &mut out[range.start * 4..range.end * 4],
                        row,
                        4,
                        &columns[range.clone()],
                    );
                }
            }
        });
        Some(match self.axis {
            Axis::Vertical => (along as u32, across as u32, small),
            Axis::Horizontal => {
                let frame = Frame {
                    width: along as u32,
                    height: across as u32,
                    rgba: small,
                };
                let turned = frame.transposed();
                (turned.width, turned.height, turned.rgba)
            }
        })
    }
}

/// The direction is unknown until something moves, so frames go to a
/// vertical and a horizontal stitcher until one of them finds a shift and the
/// other is dropped. Vertical wins a tie.
pub struct AnyDirection {
    primary: Stitcher,
    horizontal: Option<Stitcher>,
}

impl AnyDirection {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            primary: Stitcher::new(Axis::Vertical, max_bytes),
            horizontal: Some(Stitcher::new(Axis::Horizontal, max_bytes)),
        }
    }

    pub fn vertical(max_bytes: usize) -> Self {
        Self {
            primary: Stitcher::new(Axis::Vertical, max_bytes),
            horizontal: None,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn identical_frames(&self) -> u32 {
        self.primary.identical
    }

    pub fn push_verified(&mut self, frame: Frame, expected_max: i32) -> Step {
        let stitcher = &mut self.primary;
        if stitcher.full {
            return Step::Full;
        }
        stitcher.repainted = false;
        stitcher.drew_blank = false;
        let step = stitcher.place(frame, Some(expected_max));
        if matches!(step, Step::Started | Step::Moved { .. } | Step::Still) {
            stitcher.followed = stitcher.followed.saturating_add(1);
        }
        step
    }

    pub fn push(&mut self, frame: Frame) -> Step {
        let Some(horizontal) = self.horizontal.as_mut() else {
            return self.primary.push(frame);
        };
        if self.primary.prev.is_none() {
            horizontal.push_oriented(frame.transposed());
            return self.primary.push(frame);
        }
        if !self.primary.lost
            && self
                .primary
                .prev
                .as_ref()
                .is_some_and(|(prev, _)| **prev == frame)
        {
            return self.primary.push(frame);
        }
        let along = self.primary.push(frame.clone());
        if matches!(along, Step::Moved { .. }) {
            self.horizontal = None;
            return along;
        }
        let across = horizontal.push(frame);
        if matches!(across, Step::Moved { .. })
            && let Some(horizontal) = self.horizontal.take()
        {
            self.primary = horizontal;
            return across;
        }
        along
    }

    pub fn axis(&self) -> Option<Axis> {
        self.horizontal.is_none().then(|| self.primary.axis())
    }

    pub fn is_full(&self) -> bool {
        self.primary.is_full()
    }

    pub fn take_repaired(&mut self) -> bool {
        self.primary.take_repaired()
    }

    pub fn repainted(&self) -> bool {
        self.primary.repainted()
    }

    pub fn drew_blank(&self) -> bool {
        self.primary.drew_blank()
    }

    pub fn too_fast(&self) -> bool {
        self.primary.too_fast()
    }

    pub fn trace(&mut self) {
        self.primary.trace();
        if let Some(horizontal) = self.horizontal.as_mut() {
            horizontal.trace();
        }
    }

    pub fn take_trace(&mut self) -> Option<String> {
        self.primary.take_trace()
    }

    pub fn length(&self) -> usize {
        self.primary.length()
    }

    pub fn preview(&self, max_width: u32, max_height: u32) -> Option<(u32, u32, Vec<u8>)> {
        self.primary.preview(max_width, max_height)
    }

    pub fn finish(self) -> Option<Stitched> {
        let mut stitcher = self.primary;
        if stitcher.axis == Axis::Vertical
            && stitcher.bands == Some((0, 0))
            && !stitcher.full
            && !stitcher.lost
            && stitcher
                .canvas
                .as_ref()
                .is_some_and(|canvas| canvas.above.is_empty())
        {
            let mut canvas = stitcher.canvas.take()?;
            stitcher.restore_sides(&mut canvas.below);
            return Some(Stitched {
                width: (canvas.line_bytes / 3) as u32,
                height: canvas.lines() as u32,
                rgb: canvas.below,
            });
        }
        stitcher.finish()
    }
}

#[derive(Clone, Copy)]
enum LineRef<'a> {
    Rgb(&'a [u8]),
    Rgba(&'a [u8]),
}

fn transpose_rgb(image: &Stitched) -> Stitched {
    let (width, height) = (image.width as usize, image.height as usize);
    let out = scroll::transpose_rgb(&image.rgb, width, height);
    Stitched {
        width: image.height,
        height: image.width,
        rgb: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 1 << 30;

    struct Page {
        width: usize,
        lines: Vec<Vec<u8>>,
    }

    fn noise(seed: u64) -> u64 {
        let mut x = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }

    impl Page {
        fn new(width: usize, length: usize, seed: u64) -> Self {
            let mut lines = Vec::with_capacity(length);
            for y in 0..length {
                let mut line = vec![255u8; width * 4];
                let block = y / 24;
                let kind = noise(seed ^ block as u64) % 6;
                let within = y % 24;
                match kind {
                    0 => {}
                    1 => {
                        for x in 0..width {
                            let on = within > 3 && within < 20 && (x / 7 + within) % 5 < 2;
                            let v = if on { 40 } else { 235 };
                            line[x * 4..x * 4 + 3].copy_from_slice(&[v, v, 250]);
                        }
                    }
                    2 => {
                        for x in 0..width {
                            let v = ((x + y) % 256) as u8;
                            line[x * 4..x * 4 + 3].copy_from_slice(&[v, 255 - v, 128]);
                        }
                    }
                    _ => {
                        if within > 2 && within < 18 {
                            for x in 0..width {
                                let word = noise(seed ^ (y as u64) << 20 ^ (x as u64 / 6));
                                if word.is_multiple_of(3)
                                    && noise(word ^ x as u64).is_multiple_of(2)
                                {
                                    let v = (noise(word) % 90) as u8;
                                    line[x * 4..x * 4 + 3].copy_from_slice(&[v, v, v]);
                                }
                            }
                        }
                    }
                }
                lines.push(line);
            }
            Self { width, lines }
        }
    }

    fn band(width: usize, lines: usize, colour: [u8; 3], seed: u64) -> Vec<Vec<u8>> {
        (0..lines)
            .map(|y| {
                let mut line = vec![255u8; width * 4];
                for x in 0..width {
                    let mark = noise(seed ^ (y * 7919 + x) as u64).is_multiple_of(11);
                    let c = if mark { [20, 20, 20] } else { colour };
                    line[x * 4..x * 4 + 3].copy_from_slice(&c);
                }
                line
            })
            .collect()
    }

    struct Viewport<'a> {
        page: &'a Page,
        height: usize,
        header: Vec<Vec<u8>>,
        footer: Vec<Vec<u8>>,
    }

    impl Viewport<'_> {
        fn frame(&self, position: usize) -> Frame {
            let mut rgba = Vec::with_capacity(self.page.width * self.height * 4);
            for y in 0..self.height {
                let line = if y < self.header.len() {
                    &self.header[y]
                } else if y >= self.height - self.footer.len() {
                    &self.footer[y - (self.height - self.footer.len())]
                } else {
                    &self.page.lines[position + y]
                };
                rgba.extend_from_slice(line);
            }
            Frame::new(self.page.width as u32, self.height as u32, rgba).unwrap()
        }

        fn expected(&self, top: usize, bottom: usize) -> Stitched {
            let mut rgb = Vec::new();
            let header = self.header.len();
            let footer = self.footer.len();
            for line in &self.header {
                push_rgb(&mut rgb, line);
            }
            for line in &self.page.lines[top + header..bottom + self.height - footer] {
                push_rgb(&mut rgb, line);
            }
            for line in &self.footer {
                push_rgb(&mut rgb, line);
            }
            Stitched {
                width: self.page.width as u32,
                height: (rgb.len() / (self.page.width * 3)) as u32,
                rgb,
            }
        }
    }

    fn first_difference(a: &Stitched, b: &Stitched) -> Option<usize> {
        let line = a.width as usize * 3;
        a.rgb
            .chunks(line)
            .zip(b.rgb.chunks(line))
            .position(|(a, b)| a != b)
    }

    fn assert_same(actual: &Stitched, expected: &Stitched) {
        assert_eq!(
            (actual.width, actual.height),
            (expected.width, expected.height),
            "size differs; first differing line {:?}",
            first_difference(actual, expected)
        );
        assert_eq!(
            first_difference(actual, expected),
            None,
            "first differing line"
        );
    }

    fn run(viewport: &Viewport, positions: &[usize]) -> (Stitcher, Vec<Step>) {
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        let steps = positions
            .iter()
            .map(|&position| stitcher.push(viewport.frame(position)))
            .collect();
        (stitcher, steps)
    }

    fn walk(start: usize, shifts: &[i64]) -> Vec<usize> {
        let mut positions = vec![start];
        let mut at = start as i64;
        for shift in shifts {
            at += shift;
            positions.push(at as usize);
        }
        positions
    }

    #[test]
    fn every_offset_from_1_to_500_lines_stitches_without_seams() {
        let page = Page::new(160, 9000, 1);
        let viewport = Viewport {
            page: &page,
            height: 900,
            header: band(160, 40, [230, 230, 240], 2),
            footer: band(160, 30, [200, 220, 255], 3),
        };
        for offset in [
            1usize, 2, 3, 5, 8, 13, 31, 64, 99, 128, 250, 333, 420, 499, 500,
        ] {
            let steps = (8000 / offset).min(16);
            let positions: Vec<usize> = (0..=steps).map(|i| i * offset).collect();
            let (stitcher, results) = run(&viewport, &positions);
            for step in &results[1..] {
                assert!(
                    matches!(step, Step::Moved { shift, .. } if *shift == offset as i32),
                    "offset {offset}: {step:?}"
                );
            }
            let last = *positions.last().unwrap();
            assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, last));
        }
    }

    #[test]
    fn a_contiguous_vertical_capture_reuses_the_stitched_pixels() {
        let width = 120;
        let page = Page {
            width,
            lines: band(width, 1600, [220, 220, 235], 712),
        };
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = AnyDirection::new(LIMIT);
        for position in [0, 200, 400, 700, 590] {
            stitcher.push(viewport.frame(position));
        }
        let buffer = stitcher.primary.canvas.as_ref().unwrap().below.as_ptr();
        let result = stitcher.finish().unwrap();
        assert_eq!(buffer, result.rgb.as_ptr());
        assert_same(&result, &viewport.expected(0, 700));
    }

    #[test]
    fn finishing_a_lost_capture_still_trims_unsettled_rows() {
        let width = 120;
        let page = Page {
            width,
            lines: band(width, 2500, [220, 220, 235], 713),
        };
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = AnyDirection::new(LIMIT);
        assert_eq!(stitcher.push(viewport.frame(0)), Step::Started);
        assert!(matches!(
            stitcher.push(viewport.frame(200)),
            Step::Moved { .. }
        ));
        assert_eq!(stitcher.push(viewport.frame(1800)), Step::Lost);
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 0));
    }

    #[test]
    fn a_single_frame_is_the_whole_result() {
        let page = Page::new(64, 400, 4);
        let viewport = Viewport {
            page: &page,
            height: 200,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let (stitcher, steps) = run(&viewport, &[0]);
        assert_eq!(steps, vec![Step::Started]);
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 0));
    }

    #[test]
    fn frames_without_movement_change_nothing() {
        let page = Page::new(128, 3000, 5);
        let viewport = Viewport {
            page: &page,
            height: 500,
            header: band(128, 24, [240, 240, 240], 6),
            footer: Vec::new(),
        };
        let positions = [0, 0, 0, 120, 120, 120, 240, 240, 600, 600];
        let (stitcher, steps) = run(&viewport, &positions);
        assert_eq!(steps[1], Step::Still);
        assert_eq!(steps[2], Step::Still);
        assert!(matches!(steps[3], Step::Moved { shift: 120, .. }));
        assert_eq!(steps[4], Step::Still);
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 600));
    }

    #[test]
    fn sticky_header_and_footer_are_drawn_once() {
        let page = Page::new(200, 6000, 7);
        let viewport = Viewport {
            page: &page,
            height: 700,
            header: band(200, 90, [250, 250, 250], 8),
            footer: band(200, 70, [30, 30, 40], 9),
        };
        let positions = walk(0, &[180; 25]);
        let (stitcher, _) = run(&viewport, &positions);
        let result = stitcher.finish().unwrap();
        let expected = viewport.expected(0, *positions.last().unwrap());
        assert_same(&result, &expected);
        let line = 200 * 3;
        let header_first: Vec<u8> = {
            let mut rgb = Vec::new();
            push_rgb(&mut rgb, &viewport.header[0]);
            rgb
        };
        let count = result
            .rgb
            .chunks(line)
            .filter(|chunk| *chunk == header_first.as_slice())
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn blank_redraw_one_step_farther_does_not_erase_the_previous_view() {
        let page = Page::new(120, 4000, 612);
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        for position in [0, 50, 100, 150] {
            stitcher.push(viewport.frame(position));
        }
        let mut blank = viewport.frame(230);
        blank.rgba[360 * 120 * 4..].fill(200);
        assert!(matches!(
            stitcher.push(blank),
            Step::Moved { shift: 80, .. }
        ));
        let old = viewport.expected(0, 150);
        let current = stitcher.finish().unwrap();
        assert_eq!(first_difference(&current, &old), None);
    }

    #[test]
    fn a_late_tile_can_paint_after_passing_the_midpoint() {
        let width = 120;
        let page = Page::new(width, 4000, 561);
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        for (start, positions, tile, finishes) in [
            (0, [180, 240, 300, 420, 500], 600..780, [500, 520, 570, 600]),
            (
                1000,
                [820, 760, 700, 580, 500],
                820..1000,
                [500, 480, 430, 400],
            ),
        ] {
            for end in finishes {
                let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
                stitcher.push(viewport.frame(start));
                for position in positions {
                    let mut blank = viewport.frame(position);
                    let from = (tile.start - position) * width * 4;
                    let to = (tile.end - position) * width * 4;
                    blank.rgba[from..to].fill(200);
                    assert!(matches!(stitcher.push(blank), Step::Moved { .. }));
                }
                let expected = if end == 500 {
                    Step::Still
                } else {
                    Step::Moved {
                        shift: end as i32 - 500,
                        added: usize::abs_diff(end, 500),
                    }
                };
                assert_eq!(stitcher.push(viewport.frame(end)), expected);
                assert_eq!(stitcher.push(viewport.frame(end)), Step::Still);
                assert_same(
                    &stitcher.finish().unwrap(),
                    &viewport.expected(start.min(end), start.max(end)),
                );
            }
        }
    }

    #[test]
    fn a_short_placeholder_paints_after_passing_the_midpoint() {
        let width = 120;
        let page = Page {
            width,
            lines: band(width, 1400, [244, 244, 244], 561),
        };
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        for inset in [0, 12] {
            for end in [500, 520] {
                let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
                stitcher.push(viewport.frame(0));
                for position in [180, 300, 500] {
                    let mut frame = viewport.frame(position);
                    for y in 600..700 {
                        let start = (y - position) * width;
                        for x in start + inset..start + width - inset {
                            frame.rgba[x * 4..x * 4 + 3].fill(200);
                        }
                    }
                    assert!(matches!(stitcher.push(frame), Step::Moved { .. }));
                }
                assert_ne!(stitcher.push(viewport.frame(end)), Step::Lost);
                assert_eq!(stitcher.push(viewport.frame(end)), Step::Still);
                assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, end));
            }
        }
    }

    #[test]
    fn a_blank_redraw_around_a_gap_preserves_already_drawn_rows() {
        let width = 120;
        let mut page = Page {
            width,
            lines: band(width, 1400, [244, 244, 244], 561),
        };
        for line in &mut page.lines[500..600] {
            line.fill(255);
        }
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        let mut blank = viewport.frame(180);
        blank.rgba[220 * width * 4..520 * width * 4].fill(255);
        assert!(matches!(
            stitcher.push(blank),
            Step::Moved { shift: 180, .. }
        ));
        let previous = viewport.expected(0, 0);
        assert_eq!(
            first_difference(&stitcher.finish().unwrap(), &previous),
            None
        );
        assert!(matches!(
            stitcher.push(viewport.frame(220)),
            Step::Moved { shift: 40, .. }
        ));
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 220));
    }

    fn translucent_view(page: &Page, position: usize) -> Viewport<'_> {
        let mut header = band(page.width, 24, [230, 230, 235], 340);
        let mut footer = band(page.width, 18, [26, 27, 28], 341);
        for line in header.iter_mut().chain(&mut footer) {
            for pixel in line.as_chunks_mut::<4>().0 {
                pixel[1] = pixel[1].saturating_add((position % 23) as u8);
            }
        }
        Viewport {
            page,
            height: 520,
            header,
            footer,
        }
    }

    #[test]
    fn subpixel_redraw_with_a_changing_dark_header_tracks_only_overlapping_frames() {
        let width = 246;
        let mut page = Page::new(width, 4400, 491);
        for line in &mut page.lines {
            line[..12].fill(32);
        }
        let view = Viewport {
            page: &page,
            height: 720,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let repaint = |position, tint: u8| {
            let mut frame = view.frame(position);
            for pixel in frame.rgba[..24 * width * 4].as_chunks_mut::<4>().0 {
                pixel[..3].fill(16 + tint);
            }
            for pixel in frame.rgba.as_chunks_mut::<4>().0.iter_mut().step_by(23) {
                pixel[0] = pixel[0].saturating_sub(tint % 2);
            }
            frame
        };
        let mut stitcher = AnyDirection::new(LIMIT);
        assert_eq!(stitcher.push(repaint(0, 0)), Step::Started);
        let mut last = 0;
        for (position, tint) in [(174, 1), (188, 2), (248, 3), (281, 4), (370, 5)] {
            assert_eq!(
                stitcher.push(repaint(position, tint)),
                Step::Moved {
                    shift: (position - last) as i32,
                    added: position - last,
                }
            );
            last = position;
        }
        assert_eq!(stitcher.push(repaint(2900, 6)), Step::Lost);
        assert_eq!(
            stitcher.push(repaint(400, 7)),
            Step::Moved {
                shift: 30,
                added: 30
            }
        );
        let result = stitcher.finish().unwrap();
        let expected = view.expected(0, 400);
        assert_eq!(result.height, expected.height);
        let body = 24 * width * 3;
        assert!(
            result.rgb[body..]
                .iter()
                .zip(&expected.rgb[body..])
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
    }

    #[test]
    fn a_sparse_page_under_a_repainted_toolbar_tracks_after_idle_frames() {
        let width = 144;
        let mut page = Page::new(width, 2400, 206);
        for (y, line) in page.lines.iter_mut().enumerate() {
            if y % 24 >= 12 {
                line.fill(255);
            }
        }
        let view = Viewport {
            page: &page,
            height: 740,
            header: band(width, 48, [245, 247, 251], 207),
            footer: Vec::new(),
        };
        let rendered = |position, tint| {
            let mut frame = view.frame(position);
            for pixel in frame.rgba.as_chunks_mut::<4>().0.iter_mut().step_by(23) {
                pixel[2] = pixel[2].saturating_sub(tint);
            }
            frame
        };
        let first = rendered(0, 0);
        let mut stitcher = AnyDirection::new(LIMIT);
        assert_eq!(stitcher.push(first.clone()), Step::Started);
        for _ in 0..189 {
            assert_eq!(stitcher.push(first.clone()), Step::Still);
        }
        let mut previous = 0;
        for (position, tint) in [(119, 1), (378, 0), (699, 1)] {
            let frame = rendered(position, tint);
            assert_eq!(
                stitcher.push(frame.clone()),
                Step::Moved {
                    shift: (position - previous) as i32,
                    added: position - previous,
                }
            );
            assert_eq!(stitcher.push(frame), Step::Still);
            previous = position;
        }
        let result = stitcher.finish().unwrap();
        let expected = view.expected(0, previous);
        assert_eq!(result.height, expected.height);
        assert!(
            result
                .rgb
                .iter()
                .zip(expected.rgb)
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );
    }

    #[test]
    fn a_moving_header_over_a_static_repeated_list_is_not_a_scroll() {
        let width = 32;
        let frame = |second: bool| {
            let mut rgba = vec![0u8; 200 * width * 4];
            for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (y, x) = (i / width, i % width);
                let value = if y < 20 {
                    let seed = y + if second { 8 } else { 0 };
                    64 + (noise((seed * width + x) as u64) % 15) as u8 * 8 + u8::from(second)
                } else if y >= 180 {
                    if second { 255 } else { 0 }
                } else {
                    96 + (noise(((y % 8) * width + x) as u64) % 10) as u8 * 8
                };
                pixel.copy_from_slice(&[value, value, value, 255]);
            }
            Frame::new(width as u32, 200, rgba).unwrap()
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(frame(false));
        let step = stitcher.push(frame(true));
        assert!(matches!(step, Step::Still | Step::Lost), "{step:?}");
        assert_eq!(stitcher.length(), 200);
    }

    #[test]
    fn a_sticky_header_appearing_mid_capture_does_not_replace_a_gap() {
        let mut page = Page::new(160, 4000, 338);
        for line in &mut page.lines[900..1100] {
            line.fill(255);
        }
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        for position in [0, 80, 145, 250, 330, 380, 610, 730, 900, 1010, 1088, 1192] {
            let mut viewport = translucent_view(&page, position);
            if position < 500 {
                viewport.header.clear();
            }
            let step = stitcher.push(viewport.frame(position));
            assert_ne!(step, Step::Lost, "at {position}");
        }
        let mut expected = translucent_view(&page, 1192);
        expected.header.clear();
        assert_same(&stitcher.finish().unwrap(), &expected.expected(0, 1192));
    }

    #[test]
    fn changing_edge_bars_appear_only_at_the_ends_in_both_directions() {
        let page = Page::new(162, 5000, 337);
        for positions in [
            vec![0, 8, 190, 364, 378, 438, 438, 287, 455, 620, 720, 600],
            vec![720, 712, 530, 356, 342, 282, 282, 433, 265, 100, 0, 120],
        ] {
            let mut expected = translucent_view(&page, 0);
            expected.footer = translucent_view(&page, 720).footer;
            let mut stitcher = AnyDirection::new(LIMIT);
            for position in positions {
                let frame = translucent_view(&page, position).frame(position);
                let step = stitcher.push(frame);
                assert_ne!(step, Step::Lost, "at {position}");
            }
            assert_same(&stitcher.finish().unwrap(), &expected.expected(0, 720));
        }
    }

    #[test]
    fn blank_tiles_over_repeated_rows_preserve_the_first_copy() {
        let width = 120;
        let mut page = Page {
            width,
            lines: band(width, 1400, [244, 244, 244], 561),
        };
        for i in 702..720 {
            page.lines[i + 180] = page.lines[i].clone();
        }
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let (mut stitcher, _) = run(&viewport, &[0, 120]);
        let mut blank = viewport.frame(300);
        blank.rgba[100 * width * 4..480 * width * 4].fill(255);
        assert_eq!(
            stitcher.push(blank),
            Step::Moved {
                shift: 180,
                added: 180,
            }
        );
        assert_eq!(
            first_difference(&stitcher.finish().unwrap(), &viewport.expected(0, 120)),
            None
        );
    }

    #[test]
    fn changing_edge_bars_do_not_replace_a_long_plain_gap() {
        for (gap, positions) in [
            (520, vec![0, 90, 178, 259, 347, 426, 540, 625, 720, 812]),
            (520, vec![0, 230, 350, 520, 630, 708, 812]),
            (520, vec![812, 554, 443, 320, 201, 60, 0]),
            (738, vec![0, 267, 534, 801, 1068]),
            (682, vec![1068, 801, 534, 267, 0]),
            (754, vec![0, 256, 512, 768, 1024]),
            (585, vec![1024, 768, 512, 256, 0]),
        ] {
            let mut page = Page::new(160, 4000, 338);
            for line in &mut page.lines[gap..gap + 200] {
                line.fill(255);
            }
            let bottom = *positions.iter().max().unwrap();
            for padded in [false, true] {
                let view = |position| {
                    let mut view = translucent_view(&page, position);
                    if padded {
                        let tint = (position % 23) as u8;
                        view.header[..5].fill([230, 230 + tint, 235, 255].repeat(page.width));
                        view.footer[14..].fill([26, 27 + tint, 28, 255].repeat(page.width));
                    }
                    view
                };
                let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
                for &position in &positions {
                    let step = stitcher.push(view(position).frame(position));
                    assert_ne!(step, Step::Lost, "at {position}");
                }
                let mut expected = view(0);
                expected.footer = view(bottom).footer;
                assert_same(&stitcher.finish().unwrap(), &expected.expected(0, bottom));
            }
        }
    }

    #[test]
    fn scrolling_up_from_the_bottom_builds_the_same_page() {
        let page = Page::new(150, 5000, 10);
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: band(150, 32, [235, 235, 235], 11),
            footer: band(150, 20, [10, 40, 80], 12),
        };
        let start = 4000;
        let positions = walk(start, &[-150; 26]);
        let (stitcher, steps) = run(&viewport, &positions);
        assert!(matches!(steps[1], Step::Moved { shift: -150, .. }));
        assert_same(
            &stitcher.finish().unwrap(),
            &viewport.expected(*positions.last().unwrap(), start),
        );
    }

    #[test]
    fn scrolling_back_and_forth_adds_nothing_twice() {
        let page = Page::new(120, 6000, 13);
        let viewport = Viewport {
            page: &page,
            height: 500,
            header: band(120, 20, [245, 245, 245], 14),
            footer: Vec::new(),
        };
        let positions = walk(0, &[200, 200, -100, -100, 250, 250, 250, -60, 300]);
        let (stitcher, _) = run(&viewport, &positions);
        let bottom = *positions.iter().max().unwrap();
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, bottom));
    }

    #[test]
    fn too_fast_is_lost_and_scrolling_back_recovers() {
        let page = Page::new(100, 6000, 15);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        assert_eq!(stitcher.push(viewport.frame(0)), Step::Started);
        assert!(matches!(
            stitcher.push(viewport.frame(100)),
            Step::Moved { shift: 100, .. }
        ));
        assert_eq!(stitcher.push(viewport.frame(900)), Step::Lost);
        assert_eq!(stitcher.push(viewport.frame(1500)), Step::Lost);
        assert!(matches!(
            stitcher.push(viewport.frame(350)),
            Step::Moved { shift: 250, .. }
        ));
        assert!(matches!(
            stitcher.push(viewport.frame(600)),
            Step::Moved { shift: 250, .. }
        ));
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 600));
    }

    #[test]
    fn repeated_content_follows_the_unique_lines() {
        // Mostly one card repeated every 24 lines, with a unique line every
        // 300, the shape of a long list of identical rows.
        let width = 96;
        let card: Vec<Vec<u8>> = (0..24)
            .map(|y| {
                let mut line = vec![255u8; width * 4];
                for x in 0..width {
                    if y > 3 && y < 20 && noise((y * 131 + x / 3) as u64).is_multiple_of(3) {
                        line[x * 4..x * 4 + 3].copy_from_slice(&[30, 30, 60]);
                    }
                }
                line
            })
            .collect();
        let mut lines = Vec::new();
        for y in 0..5000 {
            let mut line = card[y % 24].clone();
            if y % 300 == 150 {
                for x in 0..width {
                    let v = (noise(y as u64 ^ (x as u64) << 32) % 255) as u8;
                    line[x * 4..x * 4 + 3].copy_from_slice(&[v, 0, 255 - v]);
                }
            }
            lines.push(line);
        }
        let page = Page { width, lines };
        let viewport = Viewport {
            page: &page,
            height: 640,
            header: Vec::new(),
            footer: Vec::new(),
        };
        for shift in [24i64, 48, 72, 37, 240] {
            let positions = walk(0, &[shift; 12]);
            let (stitcher, steps) = run(&viewport, &positions);
            for step in &steps[1..] {
                assert!(
                    matches!(step, Step::Moved { shift: s, .. } if *s as i64 == shift),
                    "shift {shift}: {step:?}"
                );
            }
            assert_same(
                &stitcher.finish().unwrap(),
                &viewport.expected(0, *positions.last().unwrap()),
            );
        }
    }

    #[test]
    fn slightly_different_pixels_still_line_up() {
        // Anti-aliasing and fractional positions redraw text a little
        // differently each frame, so no line hashes the same.
        let page = Page::new(140, 4000, 16);
        let viewport = Viewport {
            page: &page,
            height: 500,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        for (i, position) in walk(0, &[90; 10]).into_iter().enumerate() {
            let mut frame = viewport.frame(position);
            for (j, value) in frame.rgba.iter_mut().enumerate() {
                if j % 4 != 3 && noise((i * 7_919_993 + j) as u64).is_multiple_of(3) {
                    *value = value.saturating_add(1);
                }
            }
            let step = stitcher.push(frame);
            if i > 0 {
                assert!(
                    matches!(step, Step::Moved { shift: 90, .. }),
                    "frame {i}: {step:?}"
                );
            }
        }
        assert_eq!(stitcher.length(), 500 + 90 * 10);
    }

    #[test]
    fn horizontal_scrolling_uses_the_same_code() {
        let page = Page::new(180, 4000, 17);
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: band(180, 30, [250, 240, 230], 18),
            footer: band(180, 16, [20, 20, 20], 19),
        };
        let positions = walk(0, &[130; 20]);
        let mut stitcher = Stitcher::new(Axis::Horizontal, LIMIT);
        for &position in &positions {
            stitcher.push(viewport.frame(position).transposed());
        }
        let result = stitcher.finish().unwrap();
        let expected = transpose_rgb(&viewport.expected(0, *positions.last().unwrap()));
        assert_same(&result, &expected);
    }

    #[test]
    fn horizontal_scrolling_back_to_the_start() {
        let page = Page::new(90, 3000, 20);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let start = 2400;
        let positions = walk(start, &[-75; 30]);
        let mut stitcher = Stitcher::new(Axis::Horizontal, LIMIT);
        for &position in &positions {
            stitcher.push(viewport.frame(position).transposed());
        }
        assert_same(
            &stitcher.finish().unwrap(),
            &transpose_rgb(&viewport.expected(*positions.last().unwrap(), start)),
        );
    }

    #[test]
    fn the_first_movement_picks_the_direction() {
        let page = Page::new(160, 4000, 30);
        let viewport = Viewport {
            page: &page,
            height: 500,
            header: band(160, 24, [240, 240, 240], 31),
            footer: Vec::new(),
        };
        let positions = walk(0, &[0, 0, 110, 110, 110, -60, 200]);

        let mut down = AnyDirection::new(LIMIT);
        for &position in &positions {
            down.push(viewport.frame(position));
        }
        assert_eq!(down.axis(), Some(Axis::Vertical));
        assert_same(
            &down.finish().unwrap(),
            &viewport.expected(0, *positions.iter().max().unwrap()),
        );

        let mut sideways = AnyDirection::new(LIMIT);
        let first = sideways.push(viewport.frame(0).transposed());
        assert_eq!(first, Step::Started);
        assert_eq!(sideways.axis(), None);
        for &position in &positions[1..] {
            sideways.push(viewport.frame(position).transposed());
        }
        assert_eq!(sideways.axis(), Some(Axis::Horizontal));
        assert_same(
            &sideways.finish().unwrap(),
            &transpose_rgb(&viewport.expected(0, *positions.iter().max().unwrap())),
        );
    }

    /// Browsers show content that just scrolled in as blank tiles and paint
    /// it a frame or two later; the painted version must win.
    #[test]
    fn content_painted_after_it_scrolls_in_replaces_the_blank_tiles() {
        let page = Page::new(140, 6000, 50);
        let viewport = Viewport {
            page: &page,
            height: 500,
            header: band(140, 30, [235, 235, 235], 51),
            footer: band(140, 24, [30, 30, 40], 52),
        };
        let moving_end = 500 - 24;
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        let mut at = 0;
        for step in [90usize, 130, 60, 200, 150, 90, 170] {
            at += step;
            let mut unpainted = viewport.frame(at);
            for y in moving_end - step..moving_end {
                let line = &mut unpainted.rgba[y * 140 * 4..(y + 1) * 140 * 4];
                line.fill(255);
            }
            assert!(matches!(
                stitcher.push(unpainted),
                Step::Moved { shift, .. } if shift == step as i32
            ));
            stitcher.take_repaired();
            assert_eq!(stitcher.push(viewport.frame(at)), Step::Still);
            assert!(stitcher.take_repaired());
        }
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, at));
    }

    /// Cards that differ only in a two-line number: a jump past the search
    /// range lines every card up with another at the last small scroll,
    /// which must read as lost, not as that scroll.
    #[test]
    fn a_jump_past_the_range_over_cards_is_lost() {
        let width = 120;
        let lines: Vec<Vec<u8>> = (0..24 * 300)
            .map(|y| {
                let (card, within) = (y / 24, y % 24);
                let mut line = vec![255u8; width * 4];
                for x in 0..width {
                    let ink = match within {
                        10 | 11 => {
                            let bit = ((card + 1) >> (x / 8)) & 1 == 1;
                            x < 96 && bit == (within == 10)
                        }
                        4..20 => noise((within * 131 + x / 3) as u64).is_multiple_of(3),
                        _ => false,
                    };
                    if ink {
                        line[x * 4..x * 4 + 3].copy_from_slice(&[30, 30, 60]);
                    }
                }
                line
            })
            .collect();
        let page = Page { width, lines };
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        let mut at = 0;
        for _ in 0..6 {
            stitcher.push(viewport.frame(at));
            at += 30;
        }
        let placed = at - 30;
        // 22 cards and the last scroll: past the range, cards on cards at 30.
        assert_eq!(
            stitcher.push(viewport.frame(placed + 30 + 24 * 21)),
            Step::Lost
        );
        assert!(matches!(
            stitcher.push(viewport.frame(placed + 60)),
            Step::Moved { shift: 60, .. }
        ));
    }

    /// A lazy page: rows scroll in blank and are painted while the content
    /// stands still. That is the same view, not a lost one, and the painted
    /// rows replace the blank ones.
    #[test]
    fn rows_painted_after_they_scroll_in_keep_the_capture_placed() {
        let width = 100;
        let page = Page::new(width, 4000, 63);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let blank_from = |at: usize, from: usize| {
            let mut frame = viewport.frame(at);
            frame.rgba[from * width * 4..].fill(200);
            frame
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        assert!(matches!(
            stitcher.push(blank_from(250, 150)),
            Step::Moved { shift: 250, .. }
        ));
        assert!(stitcher.drew_blank());
        assert_eq!(stitcher.push(blank_from(250, 150)), Step::Still);
        assert!(!stitcher.repainted());
        // Most of the view paints at once.
        assert_eq!(stitcher.push(viewport.frame(250)), Step::Still);
        assert!(stitcher.repainted());
        assert!(matches!(
            stitcher.push(viewport.frame(500)),
            Step::Moved { shift: 250, .. }
        ));
        assert!(!stitcher.drew_blank());
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 500));
    }

    /// A tile a browser leaves blank for a long while still takes its drawn
    /// version while it is in view.
    #[test]
    fn rows_drawn_long_after_they_scroll_in_still_land() {
        let width = 100;
        let page = Page::new(width, 4000, 66);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut late = viewport.frame(250);
        late.rgba[150 * width * 4..].fill(200);
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        assert!(matches!(
            stitcher.push(late.clone()),
            Step::Moved { shift: 250, .. }
        ));
        for _ in 0..40 {
            assert_eq!(stitcher.push(late.clone()), Step::Still);
        }
        assert_eq!(stitcher.push(viewport.frame(250)), Step::Still);
        assert!(stitcher.repainted());
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 250));
    }

    /// A tile that scrolled in blank and is then painted as a plain gap takes
    /// the gap's colour, even though the gap is one long flat run too.
    #[test]
    fn a_blank_tile_painted_as_a_plain_gap_lands() {
        let width = 100;
        let page = Page::new(width, 4000, 68);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let with_band = |at: usize, value: u8| {
            let mut frame = viewport.frame(at);
            frame.rgba[150 * width * 4..].fill(value);
            frame
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        assert!(matches!(
            stitcher.push(with_band(250, 200)),
            Step::Moved { shift: 250, .. }
        ));
        assert_eq!(stitcher.push(with_band(250, 255)), Step::Still);
        assert!(stitcher.repainted());
        let result = stitcher.finish().unwrap();
        let row = width * 3;
        assert!(result.rgb[400 * row..650 * row].iter().all(|v| *v == 255));
    }

    /// Scrolling back over captured rows, drawn or plain, that the browser
    /// shows blank for a moment keeps what was captured.
    #[test]
    fn a_blank_redraw_never_replaces_captured_rows() {
        let width = 100;
        let page = Page::new(width, 4000, 67);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        assert!(matches!(
            stitcher.push(viewport.frame(250)),
            Step::Moved { shift: 250, .. }
        ));
        let mut back = viewport.frame(200);
        back.rgba[250 * width * 4..].fill(200);
        assert!(matches!(
            stitcher.push(back),
            Step::Moved { shift: -50, .. }
        ));
        assert!(!stitcher.repainted());
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, 250));
    }

    /// Lost right after blank rows scrolled in: they never settled, so the
    /// image ends at the last drawn line, never on the blank ones.
    #[test]
    fn a_capture_lost_with_blank_rows_keeps_only_drawn_lines() {
        let width = 100;
        let page = Page::new(width, 4000, 64);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        for _ in 0..SETTLE_FRAMES {
            stitcher.push(viewport.frame(0));
        }
        let mut unpainted = viewport.frame(200);
        unpainted.rgba[250 * width * 4..].fill(200);
        assert!(matches!(
            stitcher.push(unpainted.clone()),
            Step::Moved { shift: 200, .. }
        ));
        assert_eq!(stitcher.push(unpainted), Step::Still);
        // The page jumps out of reach before it paints.
        assert_eq!(stitcher.push(viewport.frame(2000)), Step::Lost);
        let result = stitcher.finish().unwrap();
        let expected = viewport.expected(0, 0);
        assert_same(&result, &expected);
        // Followed again, the same rows count once they hold.
        assert!(matches!(
            stitcher.push(viewport.frame(200)),
            Step::Still | Step::Moved { .. }
        ));
    }

    /// The limit falls inside a frame's new lines: that frame adds none of
    /// them, and the image ends exactly where the frame before it did.
    #[test]
    fn a_partial_last_frame_is_dropped() {
        let width = 100;
        let page = Page::new(width, 8000, 65);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        // Room for 1,351 lines plus a frame: the frame at 1000 would take the
        // canvas from 1,300 to 1,400 lines and reaches the limit 51 lines in.
        let mut stitcher = Stitcher::new(Axis::Vertical, width * 3 * (1350 + 1 + 400));
        stitcher.push(viewport.frame(0));
        for _ in 0..SETTLE_FRAMES {
            stitcher.push(viewport.frame(0));
        }
        let mut at = 0;
        loop {
            at += 100;
            let step = stitcher.push(viewport.frame(at));
            if step == Step::Full {
                break;
            }
            assert!(matches!(step, Step::Moved { added: 100, .. }), "{step:?}");
            for _ in 0..SETTLE_FRAMES {
                assert_eq!(stitcher.push(viewport.frame(at)), Step::Still);
            }
        }
        assert_eq!(at, 1000);
        for _ in 0..SETTLE_FRAMES {
            stitcher.push(viewport.frame(at));
        }
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, at - 100));
    }

    /// The frame that fills a capture up can still show blank, unpainted
    /// tiles for content that just scrolled in; none of them reach the image.
    #[test]
    fn a_capture_full_mid_frame_keeps_only_drawn_lines() {
        let width = 100;
        let page = Page::new(width, 8000, 61);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let unpainted = |at: usize| {
            let mut frame = viewport.frame(at);
            for y in 300..400 {
                frame.rgba[y * width * 4..(y + 1) * width * 4].fill(255);
            }
            frame
        };
        // Fills up 50 lines into the third frame, whose last 100 are blank.
        let mut stitcher = Stitcher::new(Axis::Vertical, width * 3 * 950);
        stitcher.push(viewport.frame(0));
        let mut at = 0;
        loop {
            at += 100;
            assert!(at < 3000, "never filled up");
            let step = stitcher.push(unpainted(at));
            if step == Step::Full {
                break;
            }
            assert!(matches!(step, Step::Moved { .. }), "at {at}: {step:?}");
            assert_eq!(stitcher.push(viewport.frame(at)), Step::Still);
        }
        let result = stitcher.finish().unwrap();
        let expected = viewport.expected(0, at);
        let row = width * 3;
        let rows = result.rgb.len() / row;
        assert!(rows >= 400, "kept {rows} lines");
        assert!(rows <= at - 100 + 400, "kept lines of the frame at {at}");
        // Every saved line is the page's own, in order, with no blank tail.
        assert_eq!(result.rgb[..], expected.rgb[..rows * row]);
        // Frames after the limit show the drawn version; once it holds,
        // those lines return.
        for _ in 0..=SETTLE_FRAMES {
            assert_eq!(stitcher.push(viewport.frame(at)), Step::Still);
        }
        let later = stitcher.finish().unwrap();
        assert!(later.rgb.len() >= result.rgb.len());
        assert_eq!(later.rgb[..], expected.rgb[..later.rgb.len()]);
    }

    /// After a fling past the region the capture stays lost until the
    /// content comes back within reach, but it is only too fast while the
    /// content moves too far between frames.
    #[test]
    fn too_fast_ends_when_the_content_slows_down() {
        let page = Page::new(100, 8000, 21);
        let viewport = Viewport {
            page: &page,
            height: 400,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        assert!(matches!(
            stitcher.push(viewport.frame(100)),
            Step::Moved { .. }
        ));
        assert!(!stitcher.too_fast());
        // The fling: far past the region in one frame.
        assert_eq!(stitcher.push(viewport.frame(2500)), Step::Lost);
        assert!(stitcher.too_fast());
        // Stopped there: still lost, no longer too fast.
        assert_eq!(stitcher.push(viewport.frame(2500)), Step::Lost);
        assert!(!stitcher.too_fast());
        // Scrolling back slowly, still out of reach.
        for at in [2480, 2460, 2440] {
            assert_eq!(stitcher.push(viewport.frame(at)), Step::Lost);
            assert!(!stitcher.too_fast(), "at {at}");
        }
        assert_eq!(stitcher.push(viewport.frame(1200)), Step::Lost);
        assert!(stitcher.too_fast());
        assert!(matches!(
            stitcher.push(viewport.frame(300)),
            Step::Moved { shift: 200, .. }
        ));
        assert!(!stitcher.too_fast());
    }

    /// Identical rows told apart only by a narrow number strip, like the
    /// proof page: a fling past the region must not snap to a wrong row.
    #[test]
    fn a_fling_over_repeated_rows_never_lands_on_the_wrong_row() {
        let width = 400;
        let lines: Vec<Vec<u8>> = (0..24 * 400)
            .map(|y| {
                let row = y / 24;
                let within = y % 24;
                let background = [[255, 255, 255], [243, 246, 251], [255, 248, 236]][row % 3];
                let mut line = vec![255u8; width * 4];
                for x in 0..width {
                    let colour = if x < 48 {
                        if (row >> (11 - x / 4)) & 1 == 1 {
                            [0, 0, 0]
                        } else {
                            [255, 255, 255]
                        }
                    } else if within > 6 && within < 17 && (x / 5 + within) % 4 == 0 && x < 300 {
                        [30, 30, 30]
                    } else {
                        background
                    };
                    line[x * 4..x * 4 + 3].copy_from_slice(&colour);
                }
                line
            })
            .collect();
        let page = Page { width, lines };
        let viewport = Viewport {
            page: &page,
            height: 600,
            header: band(width, 30, [40, 40, 50], 40),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        let mut at = 0;
        for _ in 0..20 {
            stitcher.push(viewport.frame(at));
            at += 60;
        }
        let placed = at - 60;
        for fling in [2400, 1800, 1500, 1200, 900] {
            assert_eq!(
                stitcher.push(viewport.frame(placed + fling)),
                Step::Lost,
                "fling {fling}"
            );
        }
        assert!(matches!(
            stitcher.push(viewport.frame(placed + 300)),
            Step::Moved { shift: 300, .. }
        ));
        let mut at = placed + 300;
        for _ in 0..40 {
            at += 60;
            stitcher.push(viewport.frame(at));
        }
        assert_same(&stitcher.finish().unwrap(), &viewport.expected(0, at));
    }

    #[test]
    fn a_full_result_stops_growing() {
        let page = Page::new(100, 6000, 21);
        let viewport = Viewport {
            page: &page,
            height: 300,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let cap = 100 * 3 * 1000;
        let mut stitcher = Stitcher::new(Axis::Vertical, cap);
        let mut full = false;
        for position in walk(0, &[150; 30]) {
            if stitcher.push(viewport.frame(position)) == Step::Full {
                full = true;
            }
        }
        assert!(full);
        assert!(stitcher.is_full());
        assert!(stitcher.bytes() <= cap);
        let result = stitcher.finish().unwrap();
        let expected = viewport.expected(0, 0);
        assert_eq!(&result.rgb[..expected.rgb.len()], expected.rgb.as_slice());
    }

    #[test]
    fn a_frame_of_another_size_is_lost() {
        let page = Page::new(80, 2000, 22);
        let viewport = Viewport {
            page: &page,
            height: 300,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        let other = Frame::new(81, 300, vec![0; 81 * 300 * 4]).unwrap();
        assert_eq!(stitcher.push(other), Step::Lost);
        assert!(matches!(
            stitcher.push(viewport.frame(50)),
            Step::Moved { shift: 50, .. }
        ));
        // A shorter frame, then one lost the ordinary way: the latest frame
        // searched against is still a full-height one.
        let short = Frame::new(80, 200, vec![0; 80 * 200 * 4]).unwrap();
        assert_eq!(stitcher.push(short), Step::Lost);
        assert!(!stitcher.too_fast());
        assert_eq!(stitcher.push(viewport.frame(1500)), Step::Lost);
        assert!(stitcher.too_fast());
    }

    #[test]
    fn a_blinking_caret_is_not_a_scroll() {
        let page = Page::new(120, 1000, 23);
        let viewport = Viewport {
            page: &page,
            height: 300,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        stitcher.push(viewport.frame(0));
        let mut caret = viewport.frame(0);
        for y in 140..152 {
            let at = (y * 120 + 60) * 4;
            caret.rgba[at..at + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
        assert_eq!(stitcher.push(caret), Step::Still);
        assert_eq!(stitcher.length(), 300);
    }

    #[test]
    fn preview_fits_the_box_and_keeps_the_shape() {
        let page = Page::new(400, 8000, 24);
        let viewport = Viewport {
            page: &page,
            height: 500,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let (stitcher, _) = run(&viewport, &walk(0, &[300; 20]));
        let (width, height, bgra) = stitcher.preview(220, 600).unwrap();
        assert!(width <= 220 && height <= 600);
        assert_eq!(bgra.len(), (width * height * 4) as usize);
        let length = stitcher.length() as f64;
        let shape = 400. / length;
        assert!((width as f64 / height as f64 - shape).abs() < 0.02);
        assert!(bgra.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
    }

    fn pane_frame(view: &Viewport<'_>, pos: usize, sides: (usize, usize), tick: usize) -> Frame {
        let mut frame = view.frame(pos);
        let width = view.page.width;
        for (y, line) in frame.rgba.chunks_exact_mut(width * 4).enumerate() {
            for x in (0..sides.0).chain(width - sides.1..width) {
                let v = if x + 6 >= width && (tick * 3..tick * 3 + 95).contains(&y) {
                    130
                } else if (noise((y * 23 + x / 4) as u64) % 6) < 2 {
                    50
                } else {
                    225
                };
                line[x * 4..x * 4 + 3].fill(v);
            }
            if !tick.is_multiple_of(2) {
                for pixel in line.as_chunks_mut::<4>().0.iter_mut().step_by(23) {
                    pixel[0] = pixel[0].saturating_sub(1);
                }
            }
        }
        frame
    }

    #[test]
    fn a_scrolling_pane_tracks_with_fixed_sidebars_and_a_scrollbar() {
        let width = 448;
        let page = Page::new(width, 4000, 109);
        let view = Viewport {
            page: &page,
            height: 600,
            header: band(width, 48, [240, 240, 240], 7),
            footer: band(width, 36, [45, 45, 45], 11),
        };
        for sides in [(160, 110), (0, 8), (6, 210)] {
            let mut stitcher = AnyDirection::new(LIMIT);
            let mut last = 0;
            let mut bottom = 0;
            for (tick, pos) in [0, 5, 44, 104, 202, 213, 379, 516, 488, 289, 654, 696]
                .into_iter()
                .enumerate()
            {
                let frame = pane_frame(&view, pos, sides, tick);
                let step = stitcher.push(frame.clone());
                let expected = if tick == 0 {
                    Step::Started
                } else {
                    Step::Moved {
                        shift: pos as i32 - last as i32,
                        added: pos.saturating_sub(bottom),
                    }
                };
                assert_eq!(step, expected, "sides={sides:?}, pos={pos}");
                assert_eq!(stitcher.push(frame), Step::Still);
                last = pos;
                bottom = bottom.max(pos);
            }
            assert_eq!(stitcher.axis(), Some(Axis::Vertical));
            let out = stitcher.finish().unwrap();
            let expected = view.expected(0, bottom);
            assert_eq!(out.height, expected.height);
            for (y, (actual, want)) in out
                .rgb
                .chunks_exact(width * 3)
                .zip(expected.rgb.chunks_exact(width * 3))
                .enumerate()
            {
                let body = sides.0 * 3..(width - sides.1) * 3;
                assert!(
                    actual[body.clone()]
                        .iter()
                        .zip(&want[body])
                        .all(|(a, b)| a.abs_diff(*b) <= 1),
                    "sides={sides:?}, y={y}"
                );
            }
        }
    }

    #[test]
    fn a_pane_jump_rejects_unrelated_frames_and_recovers() {
        let width = 384;
        let view = Viewport {
            page: &Page::new(width, 5000, 182),
            height: 640,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = AnyDirection::new(LIMIT);
        let mut at = |pos, tick| stitcher.push(pane_frame(&view, pos, (92, 87), tick));
        assert_eq!(at(0, 0), Step::Started);
        assert_eq!(
            at(55, 1),
            Step::Moved {
                shift: 55,
                added: 55
            }
        );
        assert_eq!(at(2213, 2), Step::Lost);
        assert_eq!(at(2255, 3), Step::Lost);
        assert_eq!(
            at(191, 4),
            Step::Moved {
                shift: 136,
                added: 136
            }
        );
    }

    #[test]
    fn a_repeated_rule_in_a_toolbar_does_not_overwrite_the_first_content_rows() {
        let width = 220;
        let page = Page::new(width, 1500, 409);
        let mut row = vec![245; width * 4];
        row[..12].fill(0);
        let view = Viewport {
            page: &page,
            height: 460,
            header: vec![row; 56],
            footer: Vec::new(),
        };
        let mut stitcher = AnyDirection::new(LIMIT);
        assert_eq!(stitcher.push(view.frame(0)), Step::Started);
        for pos in [1, 3, 6] {
            let mut frame = view.frame(pos);
            frame.rgba[4] = pos as u8;
            assert!(matches!(stitcher.push(frame), Step::Moved { .. }));
        }
        assert_same(&stitcher.finish().unwrap(), &view.expected(0, 6));
    }

    #[test]
    fn an_animated_sidebar_does_not_scroll_the_window() {
        let width = 640;
        let page = Page::new(width, 1000, 126);
        let view = Viewport {
            page: &page,
            height: 720,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut stitcher = AnyDirection::new(LIMIT);
        for tick in 0..5 {
            let mut frame = view.frame(0);
            for y in 227..315 {
                let line = &mut frame.rgba[y * width * 4..(y + 1) * width * 4];
                line[16 * 4..136 * 4].copy_from_slice(&page.lines[y + tick * 8][16 * 4..136 * 4]);
            }
            let step = stitcher.push(frame);
            assert!(!matches!(step, Step::Moved { .. }), "{step:?}");
        }
        assert_eq!(stitcher.axis(), None);
        assert_eq!(stitcher.length(), 720);
    }

    #[test]
    fn a_stepped_window_keeps_both_sidebars_and_scrolling_content_in_preview_and_output() {
        let (width, height, growth) = (352, 384, 834);
        let page = Page::new(width, height + growth, 884);
        for (header, footer) in [(0, 0), (28, 20)] {
            let view = Viewport {
                page: &page,
                height,
                header: band(width, header, [204, 211, 227], 3),
                footer: band(width, footer, [225, 228, 230], 7),
            };
            let paint = |image: &mut [u8], channels: usize, lines: usize| {
                for (y, row) in image
                    .chunks_exact_mut(width * channels)
                    .enumerate()
                    .take(lines - footer)
                    .skip(header)
                {
                    let mark = (48..62).contains(&y)
                        || (96..108).contains(&y)
                        || (lines - 58..lines - 44).contains(&y);
                    for x in (0..73).chain(275..width) {
                        let colour = if mark && x % 7 < 4 {
                            [24, 40, 64]
                        } else if x < 73 {
                            [243, 246, 254]
                        } else {
                            [193, 210, 220]
                        };
                        row[x * channels..x * channels + 3].copy_from_slice(&colour);
                    }
                }
            };
            let mut cap = AnyDirection::vertical(LIMIT);
            let mut last = 0;
            for pos in [0, 92, 197, 284, 408, 537, 648, 721, growth] {
                let mut frame = view.frame(pos);
                paint(&mut frame.rgba, 4, height);
                let step = cap.push_verified(frame, 150);
                if pos > 0 {
                    assert_eq!(
                        step,
                        Step::Moved {
                            shift: (pos - last) as i32,
                            added: pos - last
                        }
                    );
                }
                last = pos;
            }
            let mut expected = view.expected(0, growth);
            paint(&mut expected.rgb, 3, height + growth);
            let (w, h, preview) = cap.preview(width as u32, (height + growth) as u32).unwrap();
            assert_eq!((w, h), (expected.width, expected.height));
            assert!(
                preview
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(expected.rgb.as_chunks::<3>().0)
                    .all(|(a, b)| *a == [b[2], b[1], b[0], 255])
            );
            assert_same(&cap.finish().unwrap(), &expected);
        }
    }

    #[test]
    fn an_initially_empty_margin_keeps_later_wide_content() {
        let mut page = Page::new(360, 2400, 481);
        for row in &mut page.lines[..700] {
            row[..96 * 4].fill(255);
        }
        let view = Viewport {
            page: &page,
            height: 420,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut cap = AnyDirection::vertical(LIMIT);
        for pos in [0, 105, 213, 378, 497, 651, 780, 941] {
            let step = cap.push_verified(view.frame(pos), 220);
            assert!(matches!(step, Step::Started | Step::Moved { .. }));
        }
        assert_same(&cap.finish().unwrap(), &view.expected(0, 941));
    }

    #[test]
    fn verified_steps_preserve_the_last_accepted_frame_on_loss_and_at_capacity() {
        let width = 80;
        let page = Page::new(width, 4000, 195);
        let view = Viewport {
            page: &page,
            height: 440,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut cap = AnyDirection::vertical(width * 3 * (440 * 2 + 230));
        assert_eq!(cap.push_verified(view.frame(0), 150), Step::Started);
        assert_eq!(
            cap.push_verified(view.frame(120), 150),
            Step::Moved {
                shift: 120,
                added: 120
            }
        );
        for pos in [72, 354, 1500] {
            assert_eq!(cap.push_verified(view.frame(pos), 150), Step::Lost);
            assert_eq!(cap.length(), 560);
            assert_same(&cap.primary.finish().unwrap(), &view.expected(0, 120));
        }
        assert_eq!(
            cap.push_verified(view.frame(215), 150),
            Step::Moved {
                shift: 95,
                added: 95
            }
        );
        assert_eq!(cap.push_verified(view.frame(245), 150), Step::Full);
        assert!(cap.is_full());
        assert_same(&cap.finish().unwrap(), &view.expected(0, 215));
    }

    #[test]
    fn a_still_repaint_can_use_a_previously_empty_margin() {
        let width = 220;
        let mut page = Page::new(width, 1300, 891);
        for row in &mut page.lines[..485] {
            row[..56 * 4].fill(255);
        }
        let view = Viewport {
            page: &page,
            height: 410,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut cap = AnyDirection::vertical(LIMIT);
        assert_eq!(cap.push_verified(view.frame(0), 150), Step::Started);
        let mut late = view.frame(120);
        for row in late.rgba.chunks_exact_mut(width * 4) {
            row[..56 * 4].fill(255);
        }
        assert_eq!(
            cap.push_verified(late, 150),
            Step::Moved {
                shift: 120,
                added: 120
            }
        );
        assert_eq!(cap.push_verified(view.frame(120), 150), Step::Still);
        assert_same(&cap.finish().unwrap(), &view.expected(0, 120));
    }

    #[test]
    fn verification_does_not_append_a_moving_banner_on_a_stationary_page() {
        let width = 240;
        let page = Page::new(width, 1200, 543);
        let view = Viewport {
            page: &page,
            height: 720,
            header: Vec::new(),
            footer: Vec::new(),
        };
        let mut cap = AnyDirection::vertical(LIMIT);
        let mut first = view.frame(0);
        let mut next = first.clone();
        let banner = band(width, 124, [215, 243, 250], 563).concat();
        first.rgba[..100 * width * 4].copy_from_slice(&banner[..100 * width * 4]);
        next.rgba[..100 * width * 4].copy_from_slice(&banner[24 * width * 4..]);
        assert_eq!(cap.push_verified(first.clone(), 160), Step::Started);
        assert_eq!(cap.push_verified(next, 160), Step::Lost);
        let mut expected = Vec::new();
        push_rgb(&mut expected, &first.rgba);
        assert_eq!(cap.finish().unwrap().rgb, expected);
    }

    fn sparse_window(position: usize) -> Frame {
        let (width, height) = (1120, 720);
        let mut rgba = vec![255; width * height * 4];
        for (y, line) in rgba.chunks_exact_mut(width * 4).enumerate() {
            for x in (0..180).chain(905..1085) {
                line[x * 4..x * 4 + 3].fill(noise((y * width + x) as u64) as u8);
            }
            let row = y + position;
            if (90..694).contains(&y) && row % 72 < 14 {
                for x in 353..591 {
                    let ink = noise((row * width + x / 3) as u64) as u8;
                    line[x * 4..x * 4 + 3].fill(ink);
                }
            }
        }
        Frame::new(width as u32, height as u32, rgba).unwrap()
    }

    #[test]
    fn verified_steps_check_the_scrolling_pane_before_accepting_a_stationary_match() {
        let mut cap = AnyDirection::vertical(LIMIT);
        let mut last = 0;
        for pos in [
            0, 181, 377, 534, 702, 893, 1063, 1261, 1467, 1612, 1817, 2039,
        ] {
            let frame = sparse_window(pos);
            let step = cap.push_verified(frame.clone(), 300);
            if pos == 0 {
                assert_eq!(step, Step::Started);
            } else {
                assert_eq!(
                    step,
                    Step::Moved {
                        shift: (pos - last) as i32,
                        added: pos - last
                    }
                );
            }
            assert_eq!(cap.push_verified(frame, 300), Step::Still);
            last = pos;
        }
        assert_eq!(cap.length(), 720 + last);
    }

    #[test]
    fn verified_stationary_text_noise_and_an_animated_corner_do_not_extend_the_page() {
        let mut cap = AnyDirection::vertical(LIMIT);
        let first = sparse_window(0);
        assert_eq!(cap.push_verified(first.clone(), 300), Step::Started);
        for tick in 1..=5 {
            let mut frame = first.clone();
            for pixel in frame.rgba.as_chunks_mut::<4>().0.iter_mut().step_by(27) {
                pixel[0] = pixel[0].saturating_sub(1);
            }
            for y in 131..179 {
                let from = first.line(y + 7 * tick);
                let start = y * 1120 * 4;
                frame.rgba[start..start + 166 * 4].copy_from_slice(&from[..166 * 4]);
            }
            assert!(matches!(
                cap.push_verified(frame, 300),
                Step::Still | Step::Lost
            ));
            assert_eq!(cap.length(), 720);
        }
    }

    #[test]
    fn sparse_pane_matches_outside_the_verified_step_leave_the_reference_intact() {
        let mut cap = AnyDirection::vertical(LIMIT);
        assert_eq!(cap.push_verified(sparse_window(0), 300), Step::Started);
        assert_eq!(
            cap.push_verified(sparse_window(181), 300),
            Step::Moved {
                shift: 181,
                added: 181
            }
        );
        for pos in [71, 518] {
            assert_eq!(cap.push_verified(sparse_window(pos), 300), Step::Lost);
            assert_eq!(cap.length(), 901);
        }
        assert_eq!(
            cap.push_verified(sparse_window(377), 300),
            Step::Moved {
                shift: 196,
                added: 196
            }
        );
    }

    #[test]
    fn rejects_a_frame_with_the_wrong_byte_count() {
        assert!(Frame::new(10, 10, vec![0; 399]).is_none());
        assert!(Frame::new(0, 10, Vec::new()).is_none());
        assert!(Frame::new(10, 10, vec![0; 400]).is_some());
        assert!(Frame::new(u32::MAX, u32::MAX, Vec::new()).is_none());
    }

    /// `cargo test --release -p cap-desktop-gpui scroll_stitch::tests::timing
    /// -- --ignored --nocapture`: per-frame cost at a Retina region.
    #[test]
    #[ignore]
    fn timing() {
        let (width, height) = (2400usize, 1600usize);
        let page = Page::new(width, 30_000, 25);
        let viewport = Viewport {
            page: &page,
            height,
            header: band(width, 120, [240, 240, 240], 26),
            footer: band(width, 80, [30, 30, 30], 27),
        };
        let frames: Vec<Frame> = walk(0, &[60; 120])
            .into_iter()
            .map(|position| viewport.frame(position))
            .collect();
        let mut stitcher = Stitcher::new(Axis::Vertical, LIMIT);
        let mut times = Vec::new();
        for frame in frames {
            let started = std::time::Instant::now();
            stitcher.push(frame);
            times.push(started.elapsed().as_secs_f64() * 1000.);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p50 = times[times.len() / 2];
        let p95 = times[times.len() * 95 / 100];
        let max = times[times.len() - 1];
        let started = std::time::Instant::now();
        let preview = stitcher.preview(220, 700).unwrap();
        let preview_ms = started.elapsed().as_secs_f64() * 1000.;
        let started = std::time::Instant::now();
        let result = stitcher.finish().unwrap();
        let finish_ms = started.elapsed().as_secs_f64() * 1000.;
        println!(
            "push {width}x{height}: p50 {p50:.2} ms, p95 {p95:.2} ms, max {max:.2} ms; preview {}x{} {preview_ms:.2} ms; finish {}x{} {finish_ms:.2} ms",
            preview.0, preview.1, result.width, result.height
        );
        assert_eq!(result.height as usize, 1600 + 60 * 120);
    }

    fn observe_reference(
        fixed: &mut FixedSides,
        prev: &Frame,
        frame: &Frame,
        body: std::ops::Range<usize>,
    ) {
        let width = frame.width as usize;
        fixed.unchanged.resize(width, true);
        for (block, flags) in fixed.unchanged.chunks_mut(32).enumerate() {
            if !flags.contains(&true) {
                continue;
            }
            let start = block * 32 * 4;
            let end = start + flags.len() * 4;
            for y in body.clone() {
                let before = &prev.line(y)[start..end];
                let after = &frame.line(y)[start..end];
                if before == after
                    || before
                        .iter()
                        .zip(after)
                        .fold(0u8, |d, (a, b)| d.max(a.abs_diff(*b)))
                        <= 1
                {
                    continue;
                }
                for (fixed, (a, b)) in flags.iter_mut().zip(
                    before
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(after.as_chunks::<4>().0),
                ) {
                    if *fixed && a[..3].iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 1) {
                        *fixed = false;
                    }
                }
                if !flags.contains(&true) {
                    break;
                }
            }
        }
        let mut ranges = [0..0, 0..0];
        let mut x = 0;
        while x < width {
            let first = x;
            while x < width && fixed.unchanged[x] {
                x += 1;
            }
            let span = first..x;
            if first <= width / 16 && span.len() > ranges[0].len() {
                ranges[0] = span.clone();
            }
            if x >= width - width / 16 && span.len() > ranges[1].len() {
                ranges[1] = span;
            }
            x += 1;
        }
        let inset = body.len() / 5;
        let body = body.start + inset..body.end - inset;
        for (side, columns) in fixed.sides.iter_mut().zip(ranges) {
            if columns.len() < 4 || columns.len() == width {
                *side = None;
                continue;
            }
            if side
                .as_ref()
                .is_some_and(|old| old.columns == columns && body.contains(&old.split))
            {
                continue;
            }
            let bytes = columns.start * 4..columns.end * 4;
            let mut split = body.start;
            let mut run = 1;
            let mut longest = 1;
            for y in body.start + 1..body.end {
                if prev.line(y)[bytes.clone()] == prev.line(y - 1)[bytes.clone()] {
                    run += 1;
                    if run >= longest {
                        split = y;
                        longest = run;
                    }
                } else {
                    run = 1;
                }
            }
            *side = Some(FixedSide { columns, split });
        }
    }

    fn assert_same_fixed_sides(actual: &FixedSides, expected: &FixedSides) {
        assert_eq!(actual.unchanged, expected.unchanged);
        for (actual, expected) in actual.sides.iter().zip(&expected.sides) {
            match (actual, expected) {
                (Some(a), Some(b)) => {
                    assert_eq!(a.columns, b.columns);
                    assert_eq!(a.split, b.split);
                }
                (None, None) => {}
                _ => panic!("fixed side presence mismatch"),
            }
        }
    }

    fn random_frame(width: usize, height: usize, seed: u64) -> Frame {
        let mut rgba = vec![0u8; width * height * 4];
        for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let word = noise(seed ^ index as u64);
            pixel[..3].copy_from_slice(&[word as u8, (word >> 8) as u8, (word >> 16) as u8]);
            pixel[3] = 255;
        }
        Frame::new(width as u32, height as u32, rgba).unwrap()
    }

    fn perturb_frame(base: &Frame, seed: u64) -> Frame {
        let mut rgba = base.rgba.clone();
        let pixels = rgba.len() / 4;
        for index in 0..pixels {
            let word = noise(seed ^ index as u64);
            let pixel = &mut rgba[index * 4..index * 4 + 4];
            match word % 8 {
                0 => {}
                1 => pixel[word as usize % 3] = pixel[word as usize % 3].wrapping_add(1),
                2 => pixel[word as usize % 3] = pixel[word as usize % 3].wrapping_add(2),
                3 => pixel[3] = 200,
                4 => pixel[0] = pixel[0].wrapping_add(1),
                5 => pixel[1] = pixel[1].wrapping_add(1),
                6 => pixel[2] = pixel[2].wrapping_add(1),
                _ => {
                    for value in &mut pixel[..3] {
                        *value = value.wrapping_add(3);
                    }
                }
            }
        }
        Frame {
            width: base.width,
            height: base.height,
            rgba,
        }
    }

    #[test]
    fn fixed_sides_observe_matches_reference() {
        let widths = [
            1, 2, 3, 4, 15, 16, 17, 31, 32, 33, 63, 64, 65, 95, 96, 97, 127, 128, 129, 200, 257,
            300, 511, 512, 513, 1000, 1024,
        ];
        for case in 0..300u64 {
            let width = widths[noise(case) as usize % widths.len()];
            let height = 2 + (noise(case ^ 0x55) as usize % 24);
            let mut next = random_frame(width, height, case ^ 0xA5A5);
            let mut fixed = FixedSides::default();
            let mut reference = FixedSides::default();
            for step in 0..5u64 {
                let current = perturb_frame(&next, case ^ (step << 8) ^ 0x1234);
                let start = noise(case ^ (step << 4)) as usize % height;
                let end = start + 1 + noise(case ^ (step << 9) ^ 0x99) as usize % (height - start);
                let body = start..end;
                fixed.observe(&next, &current, body.clone());
                observe_reference(&mut reference, &next, &current, body);
                assert_same_fixed_sides(&fixed, &reference);
                next = current;
            }
        }
    }

    #[test]
    fn fixed_sides_observe_resize_matches_reference() {
        let heights = 18;
        let mut fixed = FixedSides::default();
        let mut reference = FixedSides::default();
        for (step, width) in [300usize, 1, 33, 128, 65, 400, 31].into_iter().enumerate() {
            let mut next = random_frame(width, heights, (step as u64) << 20 ^ 0xBEEF);
            for inner in 0..4u64 {
                let current = perturb_frame(&next, (step as u64) << 8 ^ inner ^ 0x4321);
                let body = (noise(step as u64 ^ inner) as usize % 4)
                    ..heights - (noise(inner ^ 0x77) as usize % 3);
                fixed.observe(&next, &current, body.clone());
                observe_reference(&mut reference, &next, &current, body);
                assert_same_fixed_sides(&fixed, &reference);
                next = current;
            }
        }
    }

    fn observe_4k_frame(offset: usize, with_sidebar: bool) -> Frame {
        let width = 3840usize;
        let height = 2160usize;
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            let row = &mut rgba[y * width * 4..(y + 1) * width * 4];
            for x in 0..width {
                let pixel = &mut row[x * 4..x * 4 + 4];
                if with_sidebar && x < 320 {
                    let word = noise(0x51DE ^ (y * 3840 + x) as u64);
                    let v = if word.is_multiple_of(23) { 30 } else { 232 };
                    pixel.copy_from_slice(&[v, v, v + 4, 255]);
                } else if with_sidebar && x >= width - 16 {
                    pixel.copy_from_slice(&[180, 180, 180, 255]);
                } else {
                    let page_row = y + offset;
                    let mut c = [245u8, 245, 243, 255];
                    if (page_row % 28) >= 5 && (page_row % 28) <= 19 {
                        let word = noise(0xCAFE ^ (page_row as u64) << 12 ^ (x as u64 / 6));
                        if word.is_multiple_of(3)
                            && noise(word ^ x as u64).is_multiple_of(2)
                        {
                            let v = (noise(word) % 90) as u8;
                            c = [v, v, v, 255];
                        }
                    }
                    pixel.copy_from_slice(&c);
                }
            }
        }
        Frame::new(width as u32, height as u32, rgba).unwrap()
    }

    fn observe_4k_stress_frames() -> (Frame, Frame) {
        let width = 3840usize;
        let height = 2160usize;
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            let row = &mut rgba[y * width * 4..(y + 1) * width * 4];
            for x in 0..width {
                let v = if x / 16 % 2 == 0 {
                    ((x + y) % 251) as u8
                } else {
                    128
                };
                row[x * 4..x * 4 + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let prev = Frame::new(width as u32, height as u32, rgba.clone()).unwrap();
        let mut next = rgba;
        for y in 0..height {
            let row = &mut next[y * width * 4..(y + 1) * width * 4];
            for x in 0..width {
                if x / 16 % 2 == 1 {
                    row[x * 4] = row[x * 4].wrapping_add(7);
                }
            }
        }
        let frame = Frame::new(width as u32, height as u32, next).unwrap();
        (prev, frame)
    }

    #[test]
    #[ignore]
    fn benchmark_fixed_sides_observe_4k() {
        let prev = observe_4k_frame(0, true);
        let frame = observe_4k_frame(37, true);
        let body = 120..2040;

        let mut warm = FixedSides::default();
        warm.observe(&prev, &frame, body.clone());
        std::hint::black_box(&warm);

        let mut times = Vec::new();
        for _ in 0..20 {
            let mut fixed = FixedSides::default();
            let started = std::time::Instant::now();
            fixed.observe(&prev, &frame, body.clone());
            times.push(started.elapsed().as_secs_f64() * 1000.);
            std::hint::black_box(&fixed);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "4k observe fresh: p50 {:.3} ms, min {:.3} ms, max {:.3} ms",
            times[times.len() / 2],
            times[0],
            times[times.len() - 1]
        );

        let mut steady = FixedSides::default();
        steady.observe(&prev, &frame, body.clone());
        let mut times = Vec::new();
        for _ in 0..20 {
            let started = std::time::Instant::now();
            steady.observe(&prev, &frame, body.clone());
            times.push(started.elapsed().as_secs_f64() * 1000.);
            std::hint::black_box(&steady);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "4k observe steady: p50 {:.3} ms, min {:.3} ms, max {:.3} ms",
            times[times.len() / 2],
            times[0],
            times[times.len() - 1]
        );

        let (stress_prev, stress_frame) = observe_4k_stress_frames();
        let mut times = Vec::new();
        for _ in 0..10 {
            let mut fixed = FixedSides::default();
            let started = std::time::Instant::now();
            fixed.observe(&stress_prev, &stress_frame, 0..2160);
            times.push(started.elapsed().as_secs_f64() * 1000.);
            std::hint::black_box(&fixed);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "4k observe stress: p50 {:.3} ms, min {:.3} ms, max {:.3} ms",
            times[times.len() / 2],
            times[0],
            times[times.len() - 1]
        );
    }
}
