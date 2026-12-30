//! Finds the edge of the picture a face is in, so all of that picture can be
//! hidden and nothing beside it.

use crate::image::{Rect, RgbImage};

const RAYS: usize = 72;
/// Pairs of rays that make a circle with a third.
const TRIPLES: [(usize, usize); 4] = [(24, 48), (18, 36), (14, 41), (9, 27)];
/// How far the page's colour may vary: tightly first, then for soft edges.
const TOLERANCES: [u8; 2] = [9, 18];
const PAGE_COLOURS: usize = 5;
/// How far a page's own pixels are from its colour once compressed.
const EVEN: u8 = 7;
/// How far off an edge may be and still be where it was.
const STILL: f32 = 0.75;
/// How far a circle reaches past where it is half page, half picture: enough
/// to hide the pixels its edge shares with the page.
const EDGE: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Outline {
    pub rect: Rect,
    /// Of the corners: half the width when the picture is a circle.
    pub radius: f32,
    page: Page,
    /// Which sides have been seen to move with the page: the others may only
    /// be where a toolbar or the screen cuts the picture short.
    sure: [bool; 4],
}

/// The colour next to a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Page {
    colour: [u8; 3],
    tolerance: u8,
}

fn pixel(image: &RgbImage, x: f32, y: f32) -> Option<[u8; 3]> {
    let inside = x >= 0. && y >= 0. && x < image.width as f32 && y < image.height as f32;
    inside.then(|| {
        let at = (y as usize * image.width as usize + x as usize) * 3;
        [image.data[at], image.data[at + 1], image.data[at + 2]]
    })
}

fn apart(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap_or(0)
}

impl Page {
    fn shows(self, image: &RgbImage, x: f32, y: f32) -> Option<bool> {
        pixel(image, x, y).map(|p| apart(p, self.colour) <= self.tolerance)
    }

    /// How far out from `at` a picture turns into the page, where the two can
    /// be told apart.
    fn edge(self, image: &RgbImage, at: (f32, f32), out: (f32, f32), far: f32) -> Option<f32> {
        let differs = |by: f32| {
            let p = pixel(image, at.0 + out.0 * by, at.1 + out.1 * by)?;
            Some(apart(p, self.colour))
        };
        let inside = differs(-3.).filter(|d| *d >= 32)?;
        let outside = |step: i32| {
            differs(step as f32 * 0.25).is_some_and(|d| u32::from(d) * 5 < u32::from(inside) * 2)
        };
        (-10..=(far * 4.) as i32)
            .find(|step| (*step..step + 4).all(outside))
            .map(|step| step as f32 * 0.25)
    }

    /// The most common colours around a picture.
    fn all(image: &RgbImage, window: Rect, tolerance: u8) -> Vec<Self> {
        let step = (window.w.max(window.h) / 160.).max(1.);
        let mut bins = vec![(0u32, [0u32; 3]); 1 << 15];
        let mut count = 0;
        for row in 0..(window.h / step) as usize {
            for col in 0..(window.w / step) as usize {
                let (x, y) = (window.x + col as f32 * step, window.y + row as f32 * step);
                let Some(p) = pixel(image, x, y) else {
                    continue;
                };
                let bin = p.iter().fold(0, |bin, v| bin << 5 | usize::from(*v >> 3));
                bins[bin].0 += 1;
                for (sum, v) in bins[bin].1.iter_mut().zip(p) {
                    *sum += u32::from(v);
                }
                count += 1;
            }
        }
        bins.retain(|(n, _)| *n as f32 >= 0.015 * count as f32 && *n > 0);
        bins.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let mut pages = Vec::<Self>::new();
        for (n, sum) in bins.into_iter().take(16) {
            let colour = sum.map(|v| ((v + n / 2) / n) as u8);
            if pages.len() < PAGE_COLOURS
                && pages.iter().all(|p| apart(p.colour, colour) > tolerance)
            {
                pages.push(Self { colour, tolerance });
            }
        }
        pages
    }
}

/// How far from a face its picture's edge is looked for.
fn reach(face: Rect) -> f32 {
    2.6 * face.w.max(face.h) + 8.
}

/// The part of the screen [`Outline::find`] looks at.
pub(crate) fn window(face: Rect) -> Rect {
    let (reach, x, y) = (reach(face), face.x + face.w * 0.5, face.y + face.h * 0.5);
    Rect::new(x - reach, y - reach, 2. * reach, 2. * reach)
}

impl Outline {
    pub fn find(image: &RgbImage, face: Rect) -> Option<Self> {
        let window = window(face).clamp_to(image.width, image.height);
        let mut circles = Vec::new();
        let mut boxes = Vec::<Self>::new();
        for tolerance in TOLERANCES {
            for page in Page::all(image, window, tolerance) {
                if let Some(circle) = Circle::find(image, page, face) {
                    circles.push((circle, page));
                } else {
                    boxes.extend(find_box(image, page, face));
                }
            }
            if !circles.is_empty() {
                break;
            }
        }
        let smallest = boxes
            .into_iter()
            .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()));
        let best = circles
            .into_iter()
            .max_by(|a, b| a.0.score.total_cmp(&b.0.score));
        match best {
            Some((circle, page))
                if smallest.is_none_or(|b| b.rect.area() > 3.2 * circle.r * circle.r) =>
            {
                let exact = circle.measured(image, page).filter(|exact| {
                    let apart = (exact.x - circle.x).hypot(exact.y - circle.y);
                    apart < 1.5 && exact.r > circle.r - 1.75 && exact.on_page(image, page, face)
                });
                let circle = exact.unwrap_or(circle);
                circle
                    .inside_ring(image, page, face)
                    .or_else(|| Some(circle.outline(page)))
            }
            _ => smallest,
        }
    }

    pub fn is_circle(&self) -> bool {
        self.radius * 2. >= self.rect.w.min(self.rect.h) - 0.01
    }

    fn circle(&self) -> Option<Circle> {
        self.is_circle().then_some(Circle {
            x: self.rect.x + self.radius,
            y: self.rect.y + self.radius,
            r: self.radius,
            score: 0.,
        })
    }

    /// Whether more of the face than the picture's edge is outside a circle: a
    /// chin, a hat or dark hair can have a rounder edge than the picture's own.
    pub fn leaves_out(&self, image: &RgbImage, face: Rect) -> bool {
        let Some(circle) = self.circle() else {
            return false;
        };
        let points = (0..256).map(|i| {
            let (x, y) = ((i % 16) as f32 + 0.5, (i / 16) as f32 + 0.5);
            (face.x + face.w * x / 16., face.y + face.h * y / 16.)
        });
        let outside = points.filter(|(x, y)| (x - circle.x).hypot(y - circle.y) > circle.r + 1.);
        let colours = outside.filter_map(|(x, y)| pixel(image, x, y));
        colours
            .filter(|p| apart(*p, self.page.colour) > EVEN)
            .count()
            > 12
    }

    /// Whether all of the picture has been in view.
    pub fn is_whole(&self) -> bool {
        self.sure == [true; 4]
    }

    pub fn translate(self, dx: f32, dy: f32) -> Self {
        Self {
            rect: self.rect.translate(dx, dy),
            ..self
        }
    }

    /// Whether this is the same picture, seen better or worse than `other`.
    pub fn meets(&self, other: &Self) -> bool {
        let (a, b) = (self.rect, other.rect);
        let close = |a: f32, b: f32| (a - b).abs() <= 2.;
        (close(a.x, b.x) || close(a.right(), b.right()))
            && (close(a.y, b.y) || close(a.bottom(), b.bottom()))
    }

    /// How far the picture's edge now is from where this has it; `None` when
    /// it is not there.
    pub fn moved(&self, image: &RgbImage) -> Option<(f32, f32)> {
        if let Some(circle) = self.circle() {
            let now = circle.measured(image, self.page)?;
            return ((now.r - circle.r).abs() < 1.5)
                .then_some((now.x - circle.x, now.y - circle.y));
        }
        // One edge alone may be more of the picture coming out, not a move.
        let one = |side: usize, by: f32| {
            if self.sure[side] || by.abs() <= STILL {
                by
            } else {
                0.
            }
        };
        let shift = |side: usize, before: Option<f32>, after: Option<f32>| match (before, after) {
            (Some(a), Some(b)) if a.abs().min(b.abs()) <= STILL && (a + b).abs() >= 1.5 => Some(0.),
            (Some(a), Some(b)) => ((a + b).abs() < 1.5).then_some((b - a) * 0.5),
            (Some(a), None) => Some(-one(side, a)),
            (None, Some(b)) => Some(one(side + 2, b)),
            (None, None) => Some(0.),
        };
        let found = self.sides(image);
        (found.iter().flatten().count() >= 2).then_some(())?;
        Some((
            shift(LEFT, found[LEFT], found[RIGHT])?,
            shift(TOP, found[TOP], found[BOTTOM])?,
        ))
    }

    /// How far out each side now is from where this has it, where it shows.
    fn sides(&self, image: &RgbImage) -> [Option<f32>; 4] {
        let r = self.rect;
        [(-1., 0.), (0., -1.), (1., 0.), (0., 1.)].map(|out: (f32, f32)| {
            let mut found = (0..24)
                .filter_map(|i| {
                    let along = (i as f32 / 23. - 0.5) * 0.5;
                    let x = r.x + r.w * (0.5 + out.0 * 0.5 + out.1.abs() * along);
                    let y = r.y + r.h * (0.5 + out.1 * 0.5 + out.0.abs() * along);
                    self.page.edge(image, (x, y), out, 3.)
                })
                .collect::<Vec<_>>();
            found.sort_by(f32::total_cmp);
            (found.len() >= 8).then(|| found[found.len() / 2])
        })
    }

    /// Moves out each side that the picture now goes on past: as far as the
    /// page's move by `(dx, dy)` brought more of it out, or as far as `least`
    /// while no page shows there. `view` is the part of the screen it is in,
    /// and `lost` when its edge is not where it should be. Returns whether a
    /// side moved.
    pub fn grow(
        &mut self,
        image: &RgbImage,
        (dx, dy): (f32, f32),
        face: Rect,
        least: Rect,
        view: Rect,
        lost: bool,
    ) -> bool {
        if let Some(circle) = self.circle() {
            let now = circle.measured(image, self.page);
            let now = now.filter(|now| now.r > circle.r + 0.5).unwrap_or(circle);
            let seen = now.seen(image, self.page);
            for (i, side) in [RIGHT, BOTTOM, LEFT, TOP].into_iter().enumerate() {
                let quarter = (0..24).filter(|j| seen[(i * 24 + j + 84) % 96]);
                self.sure[side] |= quarter.count() >= 8;
            }
            *self = Self {
                sure: self.sure,
                ..now.outline(self.page)
            };
            return false;
        }
        let mut grew = false;
        for side in 0..4 {
            let r = self.rect;
            let out = if side == LEFT || side == TOP { -1. } else { 1. };
            let at = |r: Rect| [r.x, r.y, r.right(), r.bottom()][side];
            let past = |r: Rect| (at(r) - at(self.rect)) * out;
            let (away, left, over) = (
                [dx, dy, -dx, -dy][side],
                past(view),
                past(face).min(past(view)),
            );
            if left <= -1. || !(left < 1. || away >= 1. || over > 1. || lost) {
                continue;
            }
            let across = |r: Rect, inset: f32| {
                if side % 2 == LEFT {
                    (r.y + inset * r.h, r.bottom() - inset * r.h)
                } else {
                    (r.x + inset * r.w, r.right() - inset * r.w)
                }
            };
            let from = at(r) - if out < 0. { 1. } else { 0. };
            let page = |i: usize, span| share(image, self.page, side, from + out * i as f32, span);
            let ends = |i: usize| {
                let span = across(r, 0.25);
                page(i, span) + page(i + 1, span) >= 1.86
            };
            let bare = |i: usize| page(i, across(face.overlap(&view), 0.2)) >= 0.9;
            let start = if over > 1. && !(0..over as usize).all(bare) {
                over.ceil() as usize
            } else {
                0
            };
            if start == 0 && left >= 1. && ends(0) {
                self.sure[side] |= away >= 1.;
                continue;
            }
            let by = if left < 1. {
                // Cut short right there: the last pixel in view is hidden too.
                if self.sure[side] { 0. } else { left + 1. }
            } else {
                let most = past(least)
                    .min(left)
                    .max(if self.sure[side] { 0. } else { away });
                let end = (start..most.ceil() as usize).find(|i| ends(*i));
                end.map_or(most.max(start as f32), |i| i as f32)
            };
            if by <= 0. {
                continue;
            }
            self.sure[side] = false;
            if side == LEFT {
                self.rect.x -= by;
            } else if side == TOP {
                self.rect.y -= by;
            }
            *(if side % 2 == LEFT {
                &mut self.rect.w
            } else {
                &mut self.rect.h
            }) += by;
            grew = true;
        }
        grew
    }
}

fn around(count: usize) -> impl Iterator<Item = (f32, f32)> {
    (0..count).map(move |i| {
        let (sin, cos) = (std::f32::consts::TAU * i as f32 / count as f32).sin_cos();
        (cos, sin)
    })
}

#[derive(Clone, Copy)]
struct Circle {
    x: f32,
    y: f32,
    r: f32,
    score: f32,
}

impl Circle {
    fn off(&self, (x, y): (f32, f32)) -> f32 {
        ((x - self.x).hypot(y - self.y) - self.r).abs()
    }

    fn slack(&self) -> f32 {
        (0.025 * self.r).max(1.2)
    }

    fn through(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> Option<Self> {
        let d = 2. * (a.0 * (b.1 - c.1) + b.0 * (c.1 - a.1) + c.0 * (a.1 - b.1));
        let square = |p: (f32, f32)| p.0 * p.0 + p.1 * p.1;
        let x = square(a) * (b.1 - c.1) + square(b) * (c.1 - a.1) + square(c) * (a.1 - b.1);
        let y = square(a) * (c.0 - b.0) + square(b) * (a.0 - c.0) + square(c) * (b.0 - a.0);
        let (x, y) = (x / d, y / d);
        (d.abs() > 1e-3).then(|| Self {
            x,
            y,
            r: (a.0 - x).hypot(a.1 - y),
            score: 0.,
        })
    }

    /// The circle closest to most of the points.
    fn fit(points: impl Iterator<Item = (f32, f32)>) -> Option<Self> {
        let mut m = [[0f64; 4]; 3];
        let mut count = 0;
        for (x, y) in points {
            let (x, y) = (f64::from(x), f64::from(y));
            let row = [x, y, 1., (x * x + y * y) * 0.5];
            for (i, line) in m.iter_mut().enumerate() {
                for (cell, v) in line.iter_mut().zip(row) {
                    *cell += row[i] * v;
                }
            }
            count += 1;
        }
        if count < 8 {
            return None;
        }
        for i in 0..3 {
            let pivot = m[i];
            if pivot[i].abs() < 1e-9 {
                return None;
            }
            for (j, line) in m.iter_mut().enumerate() {
                if j != i {
                    let by = line[i] / pivot[i];
                    for (cell, v) in line.iter_mut().zip(pivot) {
                        *cell -= by * v;
                    }
                }
            }
        }
        let [x, y, c] = std::array::from_fn(|i| m[i][3] / m[i][i]);
        Some(Self {
            x: x as f32,
            y: y as f32,
            r: (2. * c + x * x + y * y).max(1.).sqrt() as f32,
            score: 0.,
        })
    }

    fn find(image: &RgbImage, page: Page, face: Rect) -> Option<Self> {
        let size = face.w.max(face.h);
        let (cx, cy) = (face.x + face.w * 0.5, face.y + face.h * 0.5);
        let from = 0.3 * face.w.min(face.h);
        let mut edges = Vec::<(f32, f32)>::new();
        let mut rays = Vec::with_capacity(RAYS);
        for (cos, sin) in around(RAYS) {
            let start = edges.len();
            let along = |i: usize| {
                let t = from + i as f32;
                page.shows(image, cx + cos * t, cy + sin * t)
            };
            let mut seen = [None, along(0), along(1)];
            for i in 2..(reach(face) - from) as usize {
                seen = [seen[1], seen[2], along(i)];
                if seen == [Some(false), Some(true), Some(true)] {
                    let t = from + i as f32 - 1.5;
                    edges.push((cos * t, sin * t));
                    if edges.len() - start == 4 {
                        break;
                    }
                }
            }
            rays.push(start..edges.len());
        }
        if rays.iter().filter(|ray| !ray.is_empty()).count() * 5 < RAYS * 2 {
            return None;
        }
        let near = |ray: usize| rays[ray % RAYS].clone().take(3);
        let mut votes = Vec::new();
        for ray in 0..RAYS {
            for (b, c) in TRIPLES {
                for i in near(ray) {
                    for j in near(ray + b) {
                        for k in near(ray + c) {
                            votes.extend(Self::through(edges[i], edges[j], edges[k]).filter(|c| {
                                c.r > 0.5 * size && c.r < 2.2 * size && c.x.hypot(c.y) < 0.75 * size
                            }));
                        }
                    }
                }
            }
        }
        let cell = |c: &Self| [c.x, c.y, c.r].map(|v| v.round() as i32);
        votes.sort_by_key(cell);
        let mut groups = votes
            .chunk_by(|a, b| cell(a) == cell(b))
            .collect::<Vec<_>>();
        groups.sort_by_key(|group| std::cmp::Reverse(group.len()));
        let mut best = None::<Self>;
        for group in groups.into_iter().take(40) {
            let mut circle = group[0];
            for _ in 0..3 {
                let on = |p: &(f32, f32)| circle.off(*p) <= circle.slack();
                let Some(better) = Self::fit(edges.iter().copied().filter(on)) else {
                    break;
                };
                circle = better;
            }
            if !(circle.r > 0.5 * size && circle.r < 2.2 * size) {
                continue;
            }
            let (mut seen, mut clear) = (0, 0);
            for (cos, sin) in around(96) {
                for gap in [1.5, 2.2] {
                    let r = circle.r + gap;
                    let (x, y) = (cx + circle.x + cos * r, cy + circle.y + sin * r);
                    if let Some(page) = page.shows(image, x, y) {
                        seen += 1;
                        clear += u32::from(page);
                    }
                }
            }
            if seen < 96 {
                continue;
            }
            let hit = |ray: &&std::ops::Range<usize>| {
                edges[(*ray).clone()]
                    .iter()
                    .any(|p| circle.off(*p) <= circle.slack())
            };
            let shown = seen as f32 / 192.;
            let clear = clear as f32 / seen as f32;
            let edge = rays.iter().filter(hit).count() as f32 / RAYS as f32 / shown;
            circle.score = clear * edge;
            let better = best.is_none_or(|best| {
                (circle.r < best.r - 1.5 && edge >= 0.6)
                    || ((circle.r - best.r).abs() <= 1.5 && circle.score > best.score)
            });
            if clear >= 0.86 && edge >= 0.5 && better {
                best = Some(circle);
            }
        }
        best.map(|circle| Self {
            x: circle.x + cx,
            y: circle.y + cy,
            ..circle
        })
        .filter(|circle| circle.on_page(image, page, face))
        .filter(|circle| {
            circle.is_round(image, page) || circle.inside_ring(image, page, face).is_some()
        })
    }

    /// Whether the page starts right outside the circle. Dark hair on a dark
    /// page comes close to its colour, but is not as even: a circle no bigger
    /// than the face may have left some out.
    fn on_page(&self, image: &RgbImage, page: Page, face: Rect) -> bool {
        let near = around(96).flat_map(|(cos, sin)| {
            [1.5, 2.5].map(|gap| {
                let r = self.r + gap;
                pixel(image, self.x + cos * r, self.y + sin * r)
            })
        });
        let near = near.flatten().map(|p| apart(p, page.colour));
        let near = near.collect::<Vec<_>>();
        let even = near.iter().filter(|by| **by <= EVEN).count();
        let close = near.iter().filter(|by| **by <= 4 * EVEN).count();
        let tight = 2. * self.r < 1.15 * face.w.max(face.h);
        even * 100 >= near.len() * 55 && (!tight || even * 100 >= close * 88)
    }

    /// Where its edge is seen, all round.
    fn seen(&self, image: &RgbImage, page: Page) -> Vec<bool> {
        let edge = |(cos, sin)| {
            let at = (self.x + cos * self.r, self.y + sin * self.r);
            let by = page.edge(image, at, (cos, sin), 3.);
            by.is_some_and(|by| by.abs() <= 1.75)
        };
        around(96).map(edge).collect()
    }

    /// Whether its edge is seen on more than one half of it. Less of a picture
    /// that is cut short fits circles of other sizes nearly as well.
    fn is_round(&self, image: &RgbImage, page: Page) -> bool {
        let seen = self.seen(image, page);
        (0..96).all(|from| (from..from + 48).any(|i| seen[i % 96]))
    }

    /// This circle where the picture turns into the page, all round.
    fn measured(self, image: &RgbImage, page: Page) -> Option<Self> {
        let edge = |(cos, sin)| {
            let at = (self.x + cos * self.r, self.y + sin * self.r);
            let by = self.r + page.edge(image, at, (cos, sin), 6.)?;
            Some((cos * by, sin * by))
        };
        let points = around(96).filter_map(edge).collect::<Vec<_>>();
        let first = Self::fit(points.iter().copied())?;
        let near = |p: &&(f32, f32)| first.off(**p) <= 1.;
        let on = points.iter().filter(near).count();
        let circle = Self::fit(points.iter().filter(near).copied())?;
        let circle = Self {
            x: self.x + circle.x,
            y: self.y + circle.y,
            r: circle.r + EDGE,
            ..self
        };
        (on >= 32 && on * 5 >= points.len() * 3).then_some(circle)
    }

    /// The picture alone when a ring is drawn around it with a gap between.
    fn inside_ring(self, image: &RgbImage, page: Page, face: Rect) -> Option<Outline> {
        let band = |r: f32| {
            let at = |(cos, sin)| pixel(image, self.x + cos * r, self.y + sin * r);
            around(96).filter_map(at).collect::<Vec<_>>()
        };
        let like = |band: &[[u8; 3]]| {
            let like = band.iter().filter(|p| apart(**p, page.colour) <= 40);
            like.count() as f32 / band.len().max(1) as f32
        };
        let mut bands = (1..)
            .map(|i| self.r - 0.5 * i as f32)
            .take_while(|r| *r > 0.75 * self.r)
            .map(|r| (r, band(r)));
        bands.find(|(_, band)| like(band) <= 0.2)?;
        let gap = bands.find(|(_, band)| like(band) >= 0.75)?;
        let (r, gap) = bands
            .take_while(|(_, band)| like(band) >= 0.75)
            .last()
            .unwrap_or(gap);
        let page = Page {
            colour: middle(&gap),
            ..page
        };
        let picture = Self { r, ..self }.measured(image, page)?.outline(page);
        let corners = [(0., 0.), (1., 0.), (0., 1.), (1., 1.)];
        let holds = corners.into_iter().all(|(x, y)| {
            let (x, y) = (face.x + face.w * x - self.x, face.y + face.h * y - self.y);
            x.hypot(y) <= picture.radius * 1.1
        });
        holds.then_some(picture)
    }

    fn outline(self, page: Page) -> Outline {
        Outline {
            rect: Rect::new(self.x - self.r, self.y - self.r, 2. * self.r, 2. * self.r),
            radius: self.r,
            page,
            sure: [false; 4],
        }
    }
}

fn middle(colours: &[[u8; 3]]) -> [u8; 3] {
    std::array::from_fn(|c| {
        let mut values = colours.iter().map(|p| p[c]).collect::<Vec<_>>();
        values.sort_unstable();
        values.get(values.len() / 2).copied().unwrap_or(0)
    })
}

const LEFT: usize = 0;
const TOP: usize = 1;
const RIGHT: usize = 2;
const BOTTOM: usize = 3;

/// Where a picture ends on one side.
#[derive(Clone, Copy)]
struct Side {
    at: f32,
    /// How much of the edge stands out from the page.
    sharp: f32,
    /// Whether that is the edge of the screen.
    screen: bool,
}

/// The share of the page's colour in a line across `side`'s way.
fn share(image: &RgbImage, page: Page, side: usize, at: f32, span: (f32, f32)) -> f32 {
    let (from, to) = (span.0.floor().max(0.), span.1.ceil());
    let step = ((to - from) / 48.).max(1.);
    let (mut clear, mut all) = (0, 0);
    let mut along = from;
    while along < to {
        let (x, y) = if side % 2 == LEFT {
            (at, along)
        } else {
            (along, at)
        };
        if let Some(page) = page.shows(image, x, y) {
            clear += u32::from(page);
            all += 1;
        }
        along += step;
    }
    clear as f32 / all.max(1) as f32
}

fn find_side(
    image: &RgbImage,
    page: Page,
    side: usize,
    from: f32,
    span: (f32, f32),
    reach: f32,
) -> Option<Side> {
    let end = if side % 2 == LEFT {
        image.width
    } else {
        image.height
    } as f32;
    let step = if side == LEFT || side == TOP { -1. } else { 1. };
    let mut at = from.floor().clamp(0., end - 1.);
    let (mut clear, mut before) = (0, [0f32; 5]);
    for _ in 0..=reach as usize {
        if at < 0. || at >= end {
            return Some(Side {
                at: at.clamp(0., end),
                sharp: 0.,
                screen: true,
            });
        }
        let share = share(image, page, side, at, span);
        before.rotate_left(1);
        before[4] = share;
        clear = if share >= 0.95 { clear + 1 } else { 0 };
        if clear == 3 {
            let first = at - 2. * step;
            return Some(Side {
                at: if step < 0. { first + 1. } else { first },
                sharp: 1. - before[0].min(before[1]),
                screen: false,
            });
        }
        at += step;
    }
    None
}

/// The rectangle on the page around a face.
fn find_box(image: &RgbImage, page: Page, face: Rect) -> Option<Outline> {
    let (cx, cy) = (face.x + face.w * 0.5, face.y + face.h * 0.5);
    let reach = reach(face);
    let sides = |r: Rect, inset: f32| -> Option<[Side; 4]> {
        let inset = (inset * r.w.min(r.h)).min(0.4 * r.w.min(r.h));
        let down = (r.y + inset, r.bottom() - inset);
        let across = (r.x + inset, r.right() - inset);
        Some([
            find_side(image, page, LEFT, cx, down, reach)?,
            find_side(image, page, TOP, cy, across, reach)?,
            find_side(image, page, RIGHT, cx, down, reach)?,
            find_side(image, page, BOTTOM, cy, across, reach)?,
        ])
    };
    let rect = |s: &[Side; 4]| {
        Rect::new(
            s[LEFT].at,
            s[TOP].at,
            s[RIGHT].at - s[LEFT].at,
            s[BOTTOM].at - s[TOP].at,
        )
    };
    let mut found = sides(face, 0.2)?;
    for _ in 0..3 {
        let mut r = rect(&found);
        if r.w.min(r.h) < 8. {
            return None;
        }
        // Where a picture runs into the page on one side, the other three
        // give it when it is square.
        let mut weak = found
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.screen && s.sharp < 0.3);
        let squared = match (weak.next(), weak.next()) {
            (Some((side, _)), None) if found.iter().all(|s| !s.screen) => {
                let at = match side {
                    LEFT => r.right() - r.h,
                    TOP => r.bottom() - r.w,
                    RIGHT => r.x + r.h,
                    _ => r.y + r.w,
                };
                let outward = (at < found[side].at) == (side == LEFT || side == TOP);
                outward.then_some((
                    side,
                    Side {
                        at,
                        sharp: 0.3,
                        screen: false,
                    },
                ))
            }
            _ => None,
        };
        if let Some((side, square)) = squared {
            found[side] = square;
            r = rect(&found);
        }
        found = sides(r, 0.22)?;
        if let Some((side, square)) = squared
            && !found[side].screen
        {
            found[side] = square;
        }
    }
    let r = rect(&found);
    let size = r.w.min(r.h);
    let screens = found.iter().filter(|s| s.screen).count();
    if size < 8. || screens > 2 || found.iter().any(|s| !s.screen && s.sharp < 0.3) {
        return None;
    }
    let middle = face.expand(-0.25 * face.w, -0.25 * face.h);
    if r.intersection(&middle) < 0.99 * middle.area() || is_panel(image, r) {
        return None;
    }
    let inset = 0.25 * size;
    for (side, s) in found.iter().enumerate().filter(|(_, s)| !s.screen) {
        let span = if side % 2 == LEFT {
            (r.y + inset, r.bottom() - inset)
        } else {
            (r.x + inset, r.right() - inset)
        };
        let out = if side == LEFT || side == TOP {
            [-1., -2.]
        } else {
            [0., 1.]
        };
        let clear = out.map(|by| share(image, page, side, s.at + by, span));
        if clear[0] + clear[1] < 1.86 {
            return None;
        }
    }
    let corner = |x: usize, y: usize| {
        if found[x].screen || found[y].screen {
            return None;
        }
        let (dx, dy) = (1. - x as f32, 2. - y as f32);
        let from = (found[x].at + 0.5 * dx, found[y].at + 0.5 * dy);
        let deep = (0..(size * 0.5) as usize)
            .take_while(|d| {
                let d = *d as f32;
                page.shows(image, from.0 + dx * d, from.1 + dy * d) == Some(true)
            })
            .count();
        Some(deep as f32 / (1. - std::f32::consts::FRAC_1_SQRT_2))
    };
    let corners = [(LEFT, TOP), (RIGHT, TOP), (LEFT, BOTTOM), (RIGHT, BOTTOM)];
    let radius = corners.iter().filter_map(|(x, y)| corner(*x, *y));
    let radius = radius.min_by(f32::total_cmp).unwrap_or(0.).min(size * 0.5);
    Some(Outline {
        rect: r,
        radius,
        page,
        sure: [false; 4],
    })
}

/// Whether this is a panel with things on it, not a picture: one flat colour
/// just inside its edge and over much of the rest.
fn is_panel(image: &RgbImage, r: Rect) -> bool {
    let inset = 0.2 * r.w.min(r.h);
    let line = |i: i32| (i / 3, (i % 3) as f32);
    let along = |i: i32, length: f32| inset + (length - 2. * inset) * (i as f32 + 0.5) / 24.;
    let strips = [LEFT, TOP, RIGHT, BOTTOM].map(|side| {
        let point = |i: i32| {
            let (i, deep) = line(i);
            let (across, down) = (along(i, r.w), along(i, r.h));
            let (x, y) = match side {
                LEFT => (2.5 + deep, down),
                TOP => (across, 2.5 + deep),
                RIGHT => (r.w - 2.5 - deep, down),
                _ => (across, r.h - 2.5 - deep),
            };
            pixel(image, r.x + x, r.y + y)
        };
        (0..72).filter_map(point).collect::<Vec<_>>()
    });
    let middle = middle(&strips.concat());
    let flat = |p: &[u8; 3]| apart(*p, middle) <= 5;
    let plain = strips
        .iter()
        .filter(|s| s.iter().filter(|p| flat(p)).count() * 100 >= s.len() * 85)
        .count();
    let grid = (0..48 * 48)
        .filter_map(|i| {
            let (col, row) = ((i % 48) as f32 + 0.5, (i / 48) as f32 + 0.5);
            pixel(image, r.x + r.w * col / 48., r.y + r.h * row / 48.)
        })
        .collect::<Vec<_>>();
    plain >= 3 && grid.iter().filter(|p| flat(p)).count() * 100 >= grid.len() * 35
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const PAGE: [u8; 3] = [245, 246, 250];

    /// Colours a page where `inside` says so, with a texture like a photo's.
    pub fn draw(image: &mut RgbImage, colour: [u8; 3], inside: impl Fn(f32, f32) -> bool) {
        let width = image.width as usize;
        for (i, pixel) in image.data.chunks_exact_mut(3).enumerate() {
            let (x, y) = (i % width, i / width);
            if inside(x as f32 + 0.5, y as f32 + 0.5) {
                for (c, v) in pixel.iter_mut().enumerate() {
                    *v = colour[c] - ((x * 7 + y * 5 + c * 11) % 40) as u8;
                }
            }
        }
    }

    pub fn page(width: u32, height: u32) -> RgbImage {
        let mut image = RgbImage::new(width, height);
        for pixel in image.data.chunks_exact_mut(3) {
            pixel.copy_from_slice(&PAGE);
        }
        image
    }

    fn disc(cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> bool {
        move |x, y| (x - cx).hypot(y - cy) <= r
    }

    fn close(found: Rect, true_to: Rect) -> bool {
        let sides = |r: Rect| [r.x, r.y, r.right(), r.bottom()];
        let pairs = sides(found).into_iter().zip(sides(true_to));
        pairs.into_iter().all(|(a, b)| (a - b).abs() <= 1.2)
    }

    #[test]
    fn a_round_picture_is_found_and_the_ring_around_it_left_out() {
        for ringed in [false, true] {
            let mut image = page(300, 200);
            if ringed {
                draw(&mut image, [225, 48, 108], disc(100., 90., 34.));
                image
                    .data
                    .chunks_exact_mut(3)
                    .enumerate()
                    .for_each(|(i, pixel)| {
                        if disc(100., 90., 31.)((i % 300) as f32 + 0.5, (i / 300) as f32 + 0.5) {
                            pixel.copy_from_slice(&PAGE);
                        }
                    });
            }
            draw(&mut image, [150, 110, 90], disc(100., 90., 28.));
            let found = Outline::find(&image, Rect::new(86., 70., 28., 36.)).unwrap();
            assert!(found.is_circle());
            assert!(
                close(found.rect, Rect::new(72., 62., 56., 56.)),
                "{:?}",
                found.rect
            );
        }
    }

    #[test]
    fn a_square_picture_is_found_and_followed_to_the_pixel() {
        let picture = Rect::new(60., 50., 64., 64.);
        let at = |dx: f32| {
            let mut image = page(300, 200);
            let r = picture.translate(dx, 0.);
            draw(&mut image, [150, 110, 90], |x, y| r.contains(x, y));
            image
        };
        let found = Outline::find(&at(0.), Rect::new(76., 60., 30., 38.)).unwrap();
        assert!(!found.is_circle());
        assert!(close(found.rect, picture), "{:?}", found.rect);
        let near = |found: Option<(f32, f32)>, x: f32| {
            found.is_some_and(|(dx, dy)| (dx - x).abs() <= 0.25 && dy.abs() <= 0.25)
        };
        assert!(near(found.moved(&at(0.)), 0.));
        assert!(near(found.moved(&at(2.)), 2.));
        assert_eq!(found.moved(&page(300, 200)), None);
    }

    #[test]
    fn a_picture_cut_short_grows_as_the_page_brings_it_out() {
        let shown = |top: f32, floor: f32| {
            let mut image = page(300, 200);
            draw(&mut image, [150, 110, 90], |x, y| {
                y < floor && Rect::new(60., top, 64., 64.).contains(x, y)
            });
            image
        };
        for floor in [200., 180.] {
            let start = floor - 50.;
            let face = Rect::new(76., start + 6., 30., 38.);
            let mut found = Outline::find(&shown(start, floor), face).unwrap();
            assert!(close(found.rect, Rect::new(60., start, 64., 50.)));
            for (up, height) in [(6., 56.), (12., 62.), (18., 64.), (24., 64.)] {
                found = found.translate(0., -6.);
                let image = shown(start - up, floor);
                let (dx, dy) = found.moved(&image).unwrap();
                assert!(dx.abs().max(dy.abs()) <= 0.25);
                let (face, view) = (face.translate(0., -up), Rect::new(0., 0., 300., 200.));
                let grew = found.grow(&image, (0., -6.), face, face, view, false);
                assert_eq!(grew, up < 20.);
                assert!(close(found.rect, Rect::new(60., start - up, 64., height)));
            }
        }
    }

    #[test]
    fn a_circle_seen_from_one_side_only_is_not_trusted() {
        let round = |shows: f32| {
            let mut image = page(300, 260);
            let top = 200. - shows;
            draw(&mut image, [150, 110, 90], |x, y| {
                y < 200. && disc(150., top + 60., 60.)(x, y)
            });
            let page = Page {
                colour: PAGE,
                tolerance: TOLERANCES[0],
            };
            let circle = Circle {
                x: 150.,
                y: top + 60.,
                r: 60.,
                score: 0.,
            };
            circle.is_round(&image, page)
        };
        assert!(!round(30.) && !round(50.));
        assert!(round(80.) && round(120.));
    }

    #[test]
    fn a_circle_that_leaves_part_of_the_face_out_is_noticed() {
        let mut image = page(300, 200);
        draw(&mut image, [150, 110, 90], disc(100., 100., 24.));
        let face = Rect::new(80., 66., 40., 54.);
        let chin = Outline::find(&image, Rect::new(80., 80., 40., 40.)).unwrap();
        assert!(chin.is_circle() && !chin.leaves_out(&image, face));
        draw(&mut image, [150, 110, 90], |x, y| {
            Rect::new(80., 66., 40., 30.).contains(x, y)
        });
        assert!(chin.leaves_out(&image, face));
    }

    #[test]
    fn a_panel_with_a_picture_on_it_is_not_one() {
        let mut image = page(300, 200);
        for (i, pixel) in image.data.chunks_exact_mut(3).enumerate() {
            if Rect::new(40., 30., 130., 130.).contains((i % 300) as f32, (i / 300) as f32) {
                pixel.copy_from_slice(&[200, 220, 255]);
            }
        }
        draw(&mut image, [150, 110, 90], |x, y| {
            Rect::new(90., 70., 30., 38.).contains(x, y)
        });
        let found = Outline::find(&image, Rect::new(90., 70., 30., 38.));
        assert!(found.is_none_or(|found| found.rect.w < 100.));
    }
}
