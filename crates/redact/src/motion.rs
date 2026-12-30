use std::ops::Range;

use crate::image::{GrayImage, Rect};

pub const TILE: usize = 16;
const PIXEL_DELTA: i16 = 22;
const CHANGED_PIXELS: u32 = 3;

/// Which 16x16 tiles of a track-resolution frame changed.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangeMap {
    pub cols: usize,
    pub rows: usize,
    pub bits: Vec<bool>,
}

impl ChangeMap {
    pub fn new(width: u32, height: u32) -> Self {
        let cols = (width as usize).div_ceil(TILE);
        let rows = (height as usize).div_ceil(TILE);
        Self {
            cols,
            rows,
            bits: vec![false; cols * rows],
        }
    }

    pub fn full(width: u32, height: u32) -> Self {
        let mut map = Self::new(width, height);
        map.bits.fill(true);
        map
    }

    pub fn is_empty(&self) -> bool {
        !self.bits.iter().any(|b| *b)
    }

    pub fn count(&self) -> usize {
        self.bits.iter().filter(|b| **b).count()
    }

    pub fn fraction(&self) -> f32 {
        self.count() as f32 / self.bits.len().max(1) as f32
    }

    pub fn mark_rect(&mut self, rect: Rect) {
        let x0 = (rect.x.max(0.0) as usize / TILE).min(self.cols.saturating_sub(1));
        let y0 = (rect.y.max(0.0) as usize / TILE).min(self.rows.saturating_sub(1));
        let x1 = ((rect.right().max(0.0) as usize) / TILE).min(self.cols.saturating_sub(1));
        let y1 = ((rect.bottom().max(0.0) as usize) / TILE).min(self.rows.saturating_sub(1));
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.bits[y * self.cols + x] = true;
            }
        }
    }

    pub fn intersects(&self, rect: Rect) -> bool {
        if rect.right() < 0.0 || rect.bottom() < 0.0 {
            return false;
        }
        let x0 = (rect.x.max(0.0) as usize / TILE).min(self.cols.saturating_sub(1));
        let y0 = (rect.y.max(0.0) as usize / TILE).min(self.rows.saturating_sub(1));
        let x1 = ((rect.right() as usize) / TILE).min(self.cols.saturating_sub(1));
        let y1 = ((rect.bottom() as usize) / TILE).min(self.rows.saturating_sub(1));
        (y0..=y1).any(|y| (x0..=x1).any(|x| self.bits[y * self.cols + x]))
    }
}

pub fn diff_tiles(previous: &GrayImage, current: &GrayImage) -> ChangeMap {
    let mut map = ChangeMap::new(current.width, current.height);
    if previous.width != current.width || previous.height != current.height {
        map.bits.fill(true);
        return map;
    }
    let width = current.width as usize;
    let height = current.height as usize;
    let mut counts = vec![0u32; map.cols];
    for ty in 0..map.rows {
        counts.fill(0);
        let y_end = ((ty + 1) * TILE).min(height);
        for y in ty * TILE..y_end {
            let a = &previous.data[y * width..(y + 1) * width];
            let b = &current.data[y * width..(y + 1) * width];
            for (tx, count) in counts.iter_mut().enumerate() {
                if *count >= CHANGED_PIXELS {
                    continue;
                }
                let x0 = tx * TILE;
                let x1 = (x0 + TILE).min(width);
                *count += a[x0..x1]
                    .iter()
                    .zip(&b[x0..x1])
                    .map(|(p, q)| u32::from(p.abs_diff(*q) > PIXEL_DELTA as u8))
                    .sum::<u32>();
            }
        }
        for (tx, count) in counts.iter().enumerate() {
            map.bits[ty * map.cols + tx] = *count >= CHANGED_PIXELS;
        }
    }
    map
}

const SAMPLES: usize = 8;
const PATCHES: usize = 64;
const MOVES: usize = 4;

/// How the page moved between two frames, worked out from what is on it.
pub struct Flow {
    cell: f32,
    cols: usize,
    rows: usize,
    /// Which of `moves` brought what each cell now shows, one bit each;
    /// `None` where it is too flat to tell.
    cells: Vec<Option<u8>>,
    /// The first is no move at all.
    moves: Vec<Move>,
}

struct Move {
    by: (i32, i32),
    /// The part of the screen that moves this way, and how many of the cells
    /// in it did.
    pane: Rect,
    share: (u32, u32),
}

/// Where something went, the part of the screen it scrolls in once known, and
/// which of the moves took it.
#[derive(Clone, Copy)]
pub struct Step {
    pub rect: Rect,
    pub pane: Option<Rect>,
    pub way: usize,
}

impl Step {
    pub fn still(rect: Rect, pane: Option<Rect>) -> Self {
        Self { rect, pane, way: 0 }
    }
}

impl Flow {
    pub fn between(last: &GrayImage, now: &GrayImage, changed: &ChangeMap, to_track: f32) -> Self {
        let tile = (TILE as f32 / to_track) as i32;
        let size = (tile / 2).max(1);
        let mut flow = Self {
            cell: size as f32,
            cols: (now.width as i32 / size) as usize,
            rows: (now.height as i32 / size) as usize,
            cells: Vec::new(),
            moves: vec![Move {
                by: (0, 0),
                pane: Rect::new(0., 0., now.width as f32, now.height as f32),
                share: (0, 0),
            }],
        };
        for by in moves(last, now, changed, tile) {
            flow.moves.push(Move {
                by,
                pane: Rect::default(),
                share: (0, 0),
            });
        }
        flow.cells = (0..flow.cols * flow.rows)
            .map(|i| {
                let at = ((i % flow.cols) as i32, (i / flow.cols) as i32);
                let patch = Patch::new(now, (at.0 * size, at.1 * size), size);
                (patch.contrast >= 3).then(|| {
                    let came = |m: &Move| patch.error(last, m.by, u32::MAX);
                    flow.moves.iter().enumerate().fold(0, |bits, (way, m)| {
                        bits | u8::from(came(m).is_some_and(|e| patch.fits(e))) << way
                    })
                })
            })
            .collect();
        for way in 1..flow.moves.len() {
            flow.moves[way].pane = flow.pane(way).clamp_to(now.width, now.height);
            flow.moves[way].share = flow.tally(flow.moves[way].pane, way);
        }
        flow
    }

    /// Where each move of the page would take `rect`.
    pub fn ways(&self, rect: Rect) -> impl Iterator<Item = Step> + '_ {
        let moves = self.moves.iter().enumerate().skip(1);
        moves
            .map(move |(way, m)| Step {
                rect: rect.translate(m.by.0 as f32, m.by.1 as f32),
                pane: Some(m.pane),
                way,
            })
            .filter(|step| {
                step.pane
                    .is_some_and(|pane| step.rect.intersection(&pane) > 0.)
            })
    }

    /// Whether most of what changed is something new, not something that moved.
    pub fn brings_new(&self) -> bool {
        let changed = self.cells.iter().flatten().filter(|cell| **cell & 1 == 0);
        let new = changed.clone().filter(|cell| **cell == 0).count();
        2 * new > changed.count()
    }

    /// The part of the screen that move `way` takes, out to whatever stays
    /// still beside it.
    fn pane(&self, way: usize) -> Rect {
        let (mut across, mut down) = (vec![0i32; self.cols], vec![0i32; self.rows]);
        for (i, cell) in self.cells.iter().enumerate() {
            if let Some(cell) = cell.filter(|cell| cell & 1 == 0) {
                let moved = if cell & (1 << way) == 0 { -1 } else { 1 };
                across[i % self.cols] += moved;
                down[i / self.cols] += moved;
            }
        }
        let span = |counts: &[i32]| {
            let first = counts.iter().position(|count| *count > 0)?;
            Some(first..counts.iter().rposition(|count| *count > 0)? + 1)
        };
        let (Some(cols), Some(rows)) = (span(&across), span(&down)) else {
            return Rect::default();
        };
        let still = |cols: Range<usize>, rows: Range<usize>| {
            let cells = rows.flat_map(|row| cols.clone().map(move |col| row * self.cols + col));
            let (mut stayed, mut other) = (0, 0);
            for i in cells.filter(|i| self.cells[*i].is_some()) {
                *(if self.stayed(way, i) {
                    &mut stayed
                } else {
                    &mut other
                }) += 1;
            }
            stayed > other
        };
        let grow = |span: Range<usize>, all: usize, still: &dyn Fn(usize) -> bool| {
            let start = (0..span.start).rev().find(|i| still(*i));
            let end = (span.end..all).find(|i| still(*i));
            start.map_or(0, |i| i + 1)..end.unwrap_or(all)
        };
        let rows = grow(rows, self.rows, &|row| still(cols.clone(), row..row + 1));
        let cols = grow(cols, self.cols, &|col| still(col..col + 1, rows.clone()));
        let side = |span: Range<usize>, all: usize| {
            let start = span.start as f32 * self.cell;
            let end = if span.end == all {
                f32::MAX
            } else {
                span.end as f32 * self.cell
            };
            (start, end - start)
        };
        let ((x, w), (y, h)) = (side(cols, self.cols), side(rows, self.rows));
        Rect::new(x, y, w, h)
    }

    fn stayed(&self, way: usize, cell: usize) -> bool {
        self.cells[cell].is_some_and(|cell| cell & 1 != 0 && cell & (1 << way) == 0)
    }

    /// Whether what shows at a point stayed there while move `way` passed.
    pub fn blocks(&self, way: usize, x: f32, y: f32) -> bool {
        let (col, row) = ((x / self.cell) as usize, (y / self.cell) as usize);
        way > 0
            && x >= 0.
            && y >= 0.
            && col < self.cols
            && row < self.rows
            && self.stayed(way, row * self.cols + col)
    }

    /// Of the cells now in `rect` that can be judged, how many came there with
    /// move `way`, and how many there are.
    fn tally(&self, rect: Rect, way: usize) -> (u32, u32) {
        let Move { by, pane, .. } = &self.moves[way];
        let rect = rect.overlap(pane);
        if rect.area() <= 0. {
            return (0, 0);
        }
        let span = |start: f32, end: f32, all: usize| {
            (start / self.cell) as usize..((end / self.cell).ceil() as usize).min(all)
        };
        let (mut came, mut all) = (0, 0);
        for row in span(rect.y, rect.bottom(), self.rows) {
            for col in span(rect.x, rect.right(), self.cols) {
                let Some(cell) = self.cells[row * self.cols + col] else {
                    continue;
                };
                let from = Rect::new(
                    col as f32 * self.cell - by.0 as f32,
                    row as f32 * self.cell - by.1 as f32,
                    self.cell,
                    self.cell,
                );
                let seen = from.overlap(pane) == from
                    && !self.blocks(way, from.x + from.w * 0.5, from.y + from.h * 0.5);
                if way == 0 || (cell & 1 == 0 && seen) {
                    came += u32::from(cell >> way & 1);
                    all += 1;
                }
            }
        }
        (came, all)
    }

    /// The move that brought here what is now at `at(move)`. Something with
    /// too little on it to judge goes with the pane around it.
    fn followed(&self, pane: Option<Rect>, at: impl Fn(f32, f32) -> Rect) -> Option<Step> {
        let step = |(way, m): (usize, &Move)| {
            let (dx, dy) = (m.by.0 as f32, m.by.1 as f32);
            let rect = at(dx, dy);
            let (inside, next) = match way {
                0 => (pane.unwrap_or(m.pane), pane),
                _ => (m.pane, Some(m.pane)),
            };
            let around = pane.unwrap_or_else(|| rect.union(&rect.translate(-dx, -dy)));
            if around.intersection(&inside) <= 0. {
                return None;
            }
            let own = self.tally(rect.overlap(&inside), way);
            let (rank, (came, all)) = match own {
                (came, all) if all >= 2 => (1 + came * 1000 / all, own),
                _ if way == 0 => (0, self.tally(inside, way)),
                _ => (0, m.share),
            };
            let step = Step {
                rect,
                pane: next,
                way,
            };
            (came > 0 && came * 5 >= all * 3).then_some(((rank, came), step))
        };
        let steps = self.moves.iter().enumerate().rev().filter_map(step);
        steps.max_by_key(|(rank, _)| *rank).map(|(_, step)| step)
    }

    /// Where `rect` of the last frame is now.
    pub fn forward(&self, rect: Rect, pane: Option<Rect>) -> Option<Step> {
        self.followed(pane, |dx, dy| rect.translate(dx, dy))
    }

    /// Where `rect` of this frame was in the last one.
    pub fn back(&self, rect: Rect, pane: Option<Rect>) -> Option<Step> {
        let step = self.followed(pane, |_, _| rect)?;
        let (dx, dy) = self.moves[step.way].by;
        let rect = rect.translate(-dx as f32, -dy as f32);
        Some(Step { rect, ..step })
    }
}

/// The moves that most of the changed patches made, most common first.
fn moves(last: &GrayImage, now: &GrayImage, changed: &ChangeMap, tile: i32) -> Vec<(i32, i32)> {
    let patches = (0..changed.bits.len())
        .filter(|i| changed.bits[*i])
        .map(|i| ((i % changed.cols) as i32, (i / changed.cols) as i32))
        .map(|(x, y)| Patch::new(now, (x * tile, y * tile), tile))
        .filter(|patch| patch.contrast >= 6)
        .collect::<Vec<_>>();
    let mut votes = Vec::<((i32, i32), u32)>::new();
    for patch in patches
        .iter()
        .step_by(patches.len().div_ceil(PATCHES).max(1))
    {
        let still = patch.error(last, (0, 0), u32::MAX).unwrap_or(u32::MAX);
        let mut best = (still, (0, 0));
        for d in 1..=now.height as i32 / 3 {
            if best.0 == 0 {
                break;
            }
            for by in [(0, d), (0, -d), (d, 0), (-d, 0)] {
                if let Some(error) = patch.error(last, by, best.0) {
                    best = (error, by);
                }
            }
        }
        if best.1 != (0, 0) && patch.fits(best.0) {
            match votes.iter_mut().find(|(by, _)| *by == best.1) {
                Some((_, count)) => *count += 1,
                None => votes.push((best.1, 1)),
            }
        }
    }
    votes.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let mut moves = Vec::<(i32, i32)>::new();
    for (by, _) in votes {
        let close = |m: &(i32, i32)| (m.0 - by.0).abs() + (m.1 - by.1).abs() <= 1;
        if moves.len() + 1 < MOVES && !moves.iter().any(close) {
            moves.push(by);
        }
    }
    moves
}

/// A square of a frame, sampled on a coarse grid.
struct Patch {
    at: (i32, i32),
    step: i32,
    pixels: [u8; SAMPLES * SAMPLES],
    contrast: u32,
}

impl Patch {
    fn new(image: &GrayImage, at: (i32, i32), size: i32) -> Self {
        let step = (size / SAMPLES as i32).max(1);
        let pixels = std::array::from_fn(|i| {
            let (x, y) = ((i % SAMPLES) as i32, (i / SAMPLES) as i32);
            image.get(at.0 + x * step, at.1 + y * step)
        });
        let count = pixels.len() as u32;
        let mean = pixels.iter().map(|p| u32::from(*p)).sum::<u32>() / count;
        let spread = pixels.iter().map(|p| u32::from(*p).abs_diff(mean));
        Self {
            at,
            step,
            pixels,
            contrast: spread.sum::<u32>() / count,
        }
    }

    /// The difference from `last` moved by `by`, if less than `most`.
    fn error(&self, last: &GrayImage, by: (i32, i32), most: u32) -> Option<u32> {
        let (x, y) = (self.at.0 - by.0, self.at.1 - by.1);
        let side = (SAMPLES as i32 - 1) * self.step;
        if x < 0 || y < 0 || x + side >= last.width as i32 || y + side >= last.height as i32 {
            return None;
        }
        let mut sum = 0;
        for (row, pixels) in self.pixels.chunks_exact(SAMPLES).enumerate() {
            let from = (y as usize + row * self.step as usize) * last.width as usize + x as usize;
            for (i, pixel) in pixels.iter().enumerate() {
                sum += u32::from(pixel.abs_diff(last.data[from + i * self.step as usize]));
            }
            if sum >= most {
                return None;
            }
        }
        Some(sum)
    }

    fn fits(&self, error: u32) -> bool {
        error <= (SAMPLES * SAMPLES) as u32 * (4 + self.contrast * 3 / 10)
    }
}

/// Mean absolute difference over `area` (x0, y0, x1, y1) between `current`
/// and `previous` moved by `shift`.
pub fn mean_difference(
    previous: &GrayImage,
    current: &GrayImage,
    area: (usize, usize, usize, usize),
    shift: (i32, i32),
) -> u32 {
    let (x0, y0, x1, y1) = area;
    let width = current.width as usize;
    let mut sum = 0u32;
    for y in y0..y1 {
        let row = &current.data[y * width..(y + 1) * width];
        for (x, value) in row.iter().enumerate().take(x1).skip(x0) {
            let b = previous.get(x as i32 - shift.0, y as i32 - shift.1);
            sum += u32::from(value.abs_diff(b));
        }
    }
    sum / ((x1 - x0) * (y1 - y0)).max(1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn textured(width: u32, height: u32, shift_x: i32, shift_y: i32) -> GrayImage {
        let mut image = GrayImage::new(width, height);
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let (sx, sy) = ((x - shift_x) as u32, (y - shift_y) as u32);
                let mut h = sx.wrapping_mul(0x9E37_79B1) ^ sy.wrapping_mul(0x85EB_CA77);
                h ^= h >> 15;
                h = h.wrapping_mul(0x2C1B_3C6D);
                h ^= h >> 12;
                let line = (sy / 3) % 5 < 3;
                image.data[(y as usize) * width as usize + x as usize] =
                    if line && h % 3 == 0 { 30 } else { 230 };
            }
        }
        image
    }

    #[test]
    fn a_flow_follows_each_part_of_the_screen_and_nothing_replaced() {
        let last = textured(640, 480, 0, 0);
        let scrolled = textured(640, 480, 0, -24);
        let mut now = last.clone();
        for (i, pixel) in now.data.iter_mut().enumerate() {
            if i % 640 >= 320 {
                *pixel = scrolled.data[i];
            }
        }
        let flow = Flow::between(&last, &now, &diff_tiles(&last, &now), 1.);
        let (left, right) = (
            Rect::new(100., 200., 60., 60.),
            Rect::new(450., 200., 60., 60.),
        );
        let moved = right.translate(0., -24.);
        assert_eq!(flow.forward(left, None).unwrap().rect, left);
        assert_eq!(flow.forward(right, None).unwrap().rect, moved);
        assert_eq!(flow.back(moved, None).unwrap().rect, right);
        assert!(!flow.brings_new());

        let other = textured(640, 480, 0, 1000);
        let flow = Flow::between(&last, &other, &diff_tiles(&last, &other), 1.);
        assert!(flow.forward(left, None).is_none());
        assert!(flow.brings_new());
    }

    #[test]
    fn change_map_matches_the_pixel_rule() {
        let mut seed = 5u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            seed >> 16
        };
        for _ in 0..200 {
            let (w, h) = (1 + next() % 90, 1 + next() % 70);
            let a = GrayImage {
                width: w,
                height: h,
                data: (0..w * h).map(|_| next() as u8).collect(),
            };
            let mut b = a.clone();
            for _ in 0..next() % 40 {
                let i = next() as usize % b.data.len();
                b.data[i] = b.data[i].wrapping_add(10 + (next() % 30) as u8);
            }
            let mut expected = ChangeMap::new(w, h);
            // A tile changes when at least CHANGED_PIXELS of its pixels do.
            let mut counts = vec![0u32; expected.bits.len()];
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let i = y * w as usize + x;
                    if (i16::from(a.data[i]) - i16::from(b.data[i])).abs() > PIXEL_DELTA {
                        counts[(y / TILE) * expected.cols + x / TILE] += 1;
                    }
                }
            }
            for (bit, count) in expected.bits.iter_mut().zip(counts) {
                *bit = count >= CHANGED_PIXELS;
            }
            assert_eq!(diff_tiles(&a, &b), expected);
        }
    }

    #[test]
    fn unchanged_frames_have_no_changed_tiles() {
        let a = textured(200, 120, 0, 0);
        assert!(diff_tiles(&a, &a).is_empty());
        let b = textured(200, 120, 0, 3);
        assert!(!diff_tiles(&a, &b).is_empty());
    }
}
