//! Linux: the pin draws its own shadow. Its window is bigger than the image
//! by [`MARGIN`] on every side, the image sits in the middle at the place a
//! window of its own size would have, and the shadow falls into the margin.
//! Only the image takes the pointer. The margin stays when Shadow is off, so
//! turning it on or off never moves the image.
//!
//! The shadow is drawn around the image, never under it, so a faded pin shows
//! the desktop through it and no shadow, as on macOS. It is a stack of rings
//! that all start at the image's edge (its rounded corners included) and reach
//! out as far as the macOS shadow is darker than each ring's level: stacked,
//! they read as that shadow, 2 pt lower at the bottom than at the top.
//!
//! On X11 with no compositing manager nothing behind a window shows through
//! its transparent parts: pins keep a window the size of the image there and
//! offer no Shadow.

use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2};
use std::sync::OnceLock;

use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, Edges, Hsla, IntoElement, Pixels, Point, Size,
    Styled as _, Window, canvas, fill, hsla, point, px, quad, size, transparent_black,
};

/// Room around the image for the shadow: it is under 1 % black where the
/// margin ends, two blur radii past the image's lower edge.
pub const MARGIN: f32 = 16.;
/// The macOS pin's shadow (`mac.rs`): 34 % black, a 7 pt blur, 2 pt down.
pub const OPACITY: f32 = 0.34;
pub const BLUR: f32 = 7.;
pub const OFFSET_Y: f32 = 2.;
/// Rings in the stack: each one a step of under 1 % black.
const LEVELS: usize = 24;
const FLOOR: f32 = 0.002;

/// The margin pins get in this session, decided once: none on X11 without a
/// compositing manager.
pub fn margin() -> f32 {
    static MARGIN_HERE: OnceLock<f32> = OnceLock::new();
    *MARGIN_HERE.get_or_init(|| {
        let see_through =
            cap_recording::screenshot::uses_wayland_portal() || crate::x11_query::compositing();
        if !see_through {
            tracing::info!("pins draw no shadow: no compositing manager runs on this X screen");
        }
        margin_for(see_through)
    })
}

/// Whether pins draw a shadow here (and offer the Shadow option).
pub fn active() -> bool {
    margin() > 0.
}

pub fn margin_for(see_through: bool) -> f32 {
    if see_through { MARGIN } else { 0. }
}

pub fn outset(image: Bounds<Pixels>, margin: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(image.origin.x - px(margin), image.origin.y - px(margin)),
        size: size(
            image.size.width + px(2. * margin),
            image.size.height + px(2. * margin),
        ),
    }
}

pub fn inset(window: Bounds<Pixels>, margin: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(window.origin.x + px(margin), window.origin.y + px(margin)),
        size: image_size(window.size, margin),
    }
}

pub fn image_size(window: Size<Pixels>, margin: f32) -> Size<Pixels> {
    size(
        (window.width - px(2. * margin)).max(px(0.)),
        (window.height - px(2. * margin)).max(px(0.)),
    )
}

pub fn image_rect(image: Size<Pixels>, margin: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(margin), px(margin)),
        size: image,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

const SIDES: [Side; 8] = [
    Side::Top,
    Side::Bottom,
    Side::Left,
    Side::Right,
    Side::TopLeft,
    Side::TopRight,
    Side::BottomLeft,
    Side::BottomRight,
];

impl Side {
    fn index(self) -> usize {
        SIDES.iter().position(|side| *side == self).unwrap_or(0)
    }

    /// How far past the image's edge the shadow's own edge is on this side:
    /// the 2 pt drop moves it out at the bottom and in at the top, and along
    /// the diagonal at the corners.
    fn shift(self) -> f32 {
        match self {
            Side::Top => -OFFSET_Y,
            Side::Bottom => OFFSET_Y,
            Side::Left | Side::Right => 0.,
            Side::TopLeft | Side::TopRight => -OFFSET_Y * FRAC_1_SQRT_2,
            Side::BottomLeft | Side::BottomRight => OFFSET_Y * FRAC_1_SQRT_2,
        }
    }
}

/// The macOS shadow's darkness `distance` points outside the image's edge on
/// `side`: the edge blurred by a gaussian of [`BLUR`], moved by the drop.
pub fn profile(side: Side, distance: f32) -> f32 {
    OPACITY * 0.5 * erfc((distance - side.shift()) / (BLUR * SQRT_2))
}

/// The ring stack: how far each ring reaches out on each side, and its alpha.
struct Rings {
    reach: [[f32; 8]; LEVELS],
    alpha: [f32; LEVELS],
}

fn rings() -> &'static Rings {
    static RINGS: OnceLock<Rings> = OnceLock::new();
    RINGS.get_or_init(build_rings)
}

/// Level `k` of `LEVELS`, from the darkest the shadow gets (at the image's
/// lower edge) down to [`FLOOR`].
fn level(k: usize) -> f32 {
    let top = profile(Side::Bottom, 0.);
    top + (FLOOR - top) * k as f32 / LEVELS as f32
}

fn build_rings() -> Rings {
    let mut reach = [[0.; 8]; LEVELS];
    for (ring, reach) in reach.iter_mut().enumerate() {
        for side in SIDES {
            reach[side.index()] = distance_at(side, level(ring + 1)).min(MARGIN);
        }
    }
    // A point between ring k-1's reach and ring k's is under rings k and up:
    // together they read as the middle of levels k and k+1.
    let band = |ring: usize| (level(ring) + level(ring + 1)) / 2.;
    let mut alpha = [0.; LEVELS];
    alpha[LEVELS - 1] = band(LEVELS - 1);
    for ring in (0..LEVELS - 1).rev() {
        alpha[ring] = 1. - (1. - band(ring)) / (1. - band(ring + 1));
    }
    Rings { reach, alpha }
}

/// How far out the shadow on `side` fades to `darkness`: none where it is
/// never that dark.
fn distance_at(side: Side, darkness: f32) -> f32 {
    if profile(side, 0.) <= darkness {
        return 0.;
    }
    let (mut near, mut far) = (0., 8. * MARGIN);
    for _ in 0..40 {
        let middle = (near + far) / 2.;
        if profile(side, middle) > darkness {
            near = middle;
        } else {
            far = middle;
        }
    }
    (near + far) / 2.
}

/// One piece of one ring, in the same space as the image it was made for.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// A straight band along an edge, between the corners.
    Strip { bounds: Bounds<Pixels>, alpha: f32 },
    /// A corner: the ring between the image's corner circle (`inner`) and
    /// `outer`, around `center`, in the quarter that faces `side`.
    Corner {
        center: Point<Pixels>,
        inner: f32,
        outer: f32,
        side: Side,
        alpha: f32,
    },
}

/// The shadow around an image at `image` with corners of `radius`: nothing in
/// it lies inside the image.
pub fn pieces(image: Bounds<Pixels>, radius: f32) -> Vec<Piece> {
    let (x, y) = (f32::from(image.origin.x), f32::from(image.origin.y));
    let (w, h) = (f32::from(image.size.width), f32::from(image.size.height));
    if w <= 0. || h <= 0. {
        return Vec::new();
    }
    let r = radius.min(w / 2.).min(h / 2.).max(0.);
    let rect = |left: f32, top: f32, width: f32, height: f32| Bounds {
        origin: point(px(left), px(top)),
        size: size(px(width), px(height)),
    };
    let rings = rings();
    let mut out = Vec::new();
    for (reach, &alpha) in rings.reach.iter().zip(rings.alpha.iter()) {
        let out_by = |side: Side| reach[side.index()];
        let strips = [
            (
                out_by(Side::Top),
                w - 2. * r,
                rect(x + r, y - out_by(Side::Top), w - 2. * r, out_by(Side::Top)),
            ),
            (
                out_by(Side::Bottom),
                w - 2. * r,
                rect(x + r, y + h, w - 2. * r, out_by(Side::Bottom)),
            ),
            (
                out_by(Side::Left),
                h - 2. * r,
                rect(
                    x - out_by(Side::Left),
                    y + r,
                    out_by(Side::Left),
                    h - 2. * r,
                ),
            ),
            (
                out_by(Side::Right),
                h - 2. * r,
                rect(x + w, y + r, out_by(Side::Right), h - 2. * r),
            ),
        ];
        for (width, length, bounds) in strips {
            if width > 0. && length > 0. {
                out.push(Piece::Strip { bounds, alpha });
            }
        }
        let corners = [
            (Side::TopLeft, x + r, y + r),
            (Side::TopRight, x + w - r, y + r),
            (Side::BottomLeft, x + r, y + h - r),
            (Side::BottomRight, x + w - r, y + h - r),
        ];
        for (side, cx, cy) in corners {
            let reach = out_by(side);
            if reach > 0. {
                out.push(Piece::Corner {
                    center: point(px(cx), px(cy)),
                    inner: r,
                    outer: r + reach,
                    side,
                    alpha,
                });
            }
        }
    }
    out
}

fn black(alpha: f32) -> Hsla {
    hsla(0., 0., 0., alpha)
}

/// Paint `pieces`. A corner is a quad centred on the corner's circle, rounded
/// and bordered (equal widths, so its inner edge is that circle) on the one
/// corner that faces out, and clipped to that quarter.
pub fn paint(pieces: &[Piece], window: &mut Window) {
    for piece in pieces {
        match *piece {
            Piece::Strip { bounds, alpha } => window.paint_quad(fill(bounds, black(alpha))),
            Piece::Corner {
                center,
                inner,
                outer,
                side,
                alpha,
            } => {
                let width = px(outer - inner);
                let round = px(outer);
                let zero = px(0.);
                let (radii, widths, quarter_origin) = match side {
                    Side::TopLeft => (
                        Corners {
                            top_left: round,
                            top_right: zero,
                            bottom_right: zero,
                            bottom_left: zero,
                        },
                        Edges {
                            top: width,
                            right: zero,
                            bottom: zero,
                            left: width,
                        },
                        point(center.x - round, center.y - round),
                    ),
                    Side::TopRight => (
                        Corners {
                            top_left: zero,
                            top_right: round,
                            bottom_right: zero,
                            bottom_left: zero,
                        },
                        Edges {
                            top: width,
                            right: width,
                            bottom: zero,
                            left: zero,
                        },
                        point(center.x, center.y - round),
                    ),
                    Side::BottomLeft => (
                        Corners {
                            top_left: zero,
                            top_right: zero,
                            bottom_right: zero,
                            bottom_left: round,
                        },
                        Edges {
                            top: zero,
                            right: zero,
                            bottom: width,
                            left: width,
                        },
                        point(center.x - round, center.y),
                    ),
                    _ => (
                        Corners {
                            top_left: zero,
                            top_right: zero,
                            bottom_right: round,
                            bottom_left: zero,
                        },
                        Edges {
                            top: zero,
                            right: width,
                            bottom: width,
                            left: zero,
                        },
                        point(center.x, center.y),
                    ),
                };
                let bounds = Bounds {
                    origin: point(center.x - round, center.y - round),
                    size: size(round * 2., round * 2.),
                };
                let quarter = ContentMask {
                    bounds: Bounds {
                        origin: quarter_origin,
                        size: size(round, round),
                    },
                };
                window.with_content_mask(Some(quarter), |window| {
                    window.paint_quad(quad(
                        bounds,
                        radii,
                        transparent_black(),
                        widths,
                        black(alpha),
                        BorderStyle::Solid,
                    ))
                });
            }
        }
    }
}

/// The shadow as an element over the image's own bounds (it paints outside
/// them), with corners of `radius`. It takes the image's opacity.
pub fn halo(radius: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| paint(&pieces(bounds, f32::from(radius)), window),
    )
    .absolute()
    .inset_0()
}

/// X11: the window takes the pointer on `rect` (its own points) only, through
/// its input shape. False where it is not an X11 window or the X server
/// refused.
pub fn set_x11_input(window: &Window, rect: Bounds<Pixels>) -> bool {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::{ClipOrdering, Rectangle};

    let Some(window_id) = crate::platform::x11_window_id(window) else {
        return false;
    };
    let device = device_rect(rect, window.scale_factor());
    let shaped = || -> anyhow::Result<()> {
        let (connection, _) = x11rb::connect(None)?;
        connection
            .shape_rectangles(
                SO::SET,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                window_id,
                0,
                0,
                &[Rectangle {
                    x: device.0,
                    y: device.1,
                    width: device.2,
                    height: device.3,
                }],
            )?
            .check()?;
        connection.flush()?;
        Ok(())
    };
    shaped()
        .inspect_err(|error| tracing::debug!(%error, "pin input shape not set"))
        .is_ok()
}

pub fn device_rect(rect: Bounds<Pixels>, scale: f32) -> (i16, i16, u16, u16) {
    let to = |value: Pixels| (f32::from(value) * scale).round();
    (
        to(rect.origin.x) as i16,
        to(rect.origin.y) as i16,
        to(rect.size.width).max(1.) as u16,
        to(rect.size.height).max(1.) as u16,
    )
}

/// The complementary error function, to about 1e-7 (Abramowitz and Stegun
/// 7.1.26).
fn erfc(x: f32) -> f32 {
    if x < 0. {
        return 2. - erfc(-x);
    }
    let t = 1. / (1. + 0.327_591_1 * x);
    let poly = t
        * (0.254_829_6
            + t * (-0.284_496_74 + t * (1.421_413_7 + t * (-1.453_152_1 + t * 1.061_405_4))));
    poly * (-x * x).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }
    }

    /// Whether `piece` paints the point (x, y), as the quad shader draws it.
    fn paints(piece: &Piece, x: f32, y: f32) -> bool {
        match piece {
            Piece::Strip { bounds, .. } => {
                let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                x >= left
                    && y >= top
                    && x < left + f32::from(bounds.size.width)
                    && y < top + f32::from(bounds.size.height)
            }
            Piece::Corner {
                center,
                inner,
                outer,
                side,
                ..
            } => {
                let (dx, dy) = (x - f32::from(center.x), y - f32::from(center.y));
                let facing = match side {
                    Side::TopLeft => dx <= 0. && dy <= 0.,
                    Side::TopRight => dx >= 0. && dy <= 0.,
                    Side::BottomLeft => dx <= 0. && dy >= 0.,
                    _ => dx >= 0. && dy >= 0.,
                };
                let distance = dx.hypot(dy);
                facing && distance > *inner && distance <= *outer
            }
        }
    }

    fn darkness(pieces: &[Piece], x: f32, y: f32) -> f32 {
        let through: f32 = pieces
            .iter()
            .filter(|piece| paints(piece, x, y))
            .map(|piece| match piece {
                Piece::Strip { alpha, .. } | Piece::Corner { alpha, .. } => 1. - alpha,
            })
            .product();
        1. - through
    }

    /// Whether (x, y) is inside the image: its rectangle, less the parts of
    /// the corner squares outside the corner circles.
    fn inside_image(image: Bounds<Pixels>, radius: f32, x: f32, y: f32) -> bool {
        let (left, top) = (f32::from(image.origin.x), f32::from(image.origin.y));
        let (w, h) = (f32::from(image.size.width), f32::from(image.size.height));
        let r = radius.min(w / 2.).min(h / 2.);
        if x < left || y < top || x >= left + w || y >= top + h {
            return false;
        }
        let cx = x.clamp(left + r, left + w - r);
        let cy = y.clamp(top + r, top + h - r);
        (x - cx).hypot(y - cy) <= r
    }

    /// The shadow never covers the image, so a faded pin shows none through
    /// it: every point of the image, corners included, is under no piece.
    #[test]
    fn the_shadow_never_covers_the_image() {
        for (image, radius) in [
            (rect(16., 16., 300., 200.), 18.),
            (rect(16., 16., 300., 200.), 0.),
            (rect(16.5, 16.25, 31., 23.), 18.),
            (rect(16., 16., 20., 20.), 18.),
            (rect(16., 16., 1200., 6.), 18.),
        ] {
            let pieces = pieces(image, radius);
            assert!(!pieces.is_empty());
            let (left, top) = (f32::from(image.origin.x), f32::from(image.origin.y));
            let (w, h) = (f32::from(image.size.width), f32::from(image.size.height));
            let mut checked = 0;
            for i in 0..=120 {
                for j in 0..=120 {
                    let x = left + w * i as f32 / 120.;
                    let y = top + h * j as f32 / 120.;
                    if !inside_image(image, radius, x, y) {
                        continue;
                    }
                    checked += 1;
                    for piece in &pieces {
                        assert!(
                            !paints(piece, x, y),
                            "{piece:?} paints ({x}, {y}) inside {image:?} r={radius}"
                        );
                    }
                }
            }
            assert!(checked > 1000, "{checked}");
        }
    }

    /// Outside the image the stack reads as the macOS shadow on each side:
    /// lighter at the top, darker at the bottom (the 2 pt drop).
    #[test]
    fn the_shadow_matches_the_macos_pin() {
        let image = rect(16., 16., 300., 200.);
        let pieces = pieces(image, 18.);
        let step = (profile(Side::Bottom, 0.) - FLOOR) / LEVELS as f32;
        for t in [0.5, 1.5, 3., 6., 10., 14., 15.5] {
            let cases = [
                (Side::Top, 166., 16. - t),
                (Side::Bottom, 166., 216. + t),
                (Side::Left, 16. - t, 116.),
                (Side::Right, 316. + t, 116.),
            ];
            for (side, x, y) in cases {
                let got = darkness(&pieces, x, y);
                let want = profile(side, t);
                assert!(
                    (got - want).abs() <= step,
                    "{side:?} at {t}: {got} vs {want}"
                );
            }
        }
        assert!(darkness(&pieces, 166., 16. - 0.5) < darkness(&pieces, 16. - 0.5, 116.));
        assert!(darkness(&pieces, 16. - 0.5, 116.) < darkness(&pieces, 166., 216. + 0.5));
        assert!((profile(Side::Left, 0.) - OPACITY / 2.).abs() < 1e-4);
    }

    /// Around each corner the shadow goes on from the edges, fading outward,
    /// with no gap between the corner and its straight edges.
    #[test]
    fn the_corners_carry_the_shadow_round() {
        let image = rect(16., 16., 300., 200.);
        let pieces = pieces(image, 18.);
        let corners = [
            (34., 34., -1., -1.),
            (298., 34., 1., -1.),
            (34., 198., -1., 1.),
            (298., 198., 1., 1.),
        ];
        for (cx, cy, sx, sy) in corners {
            let mut last = 1.;
            for t in [0.5, 2., 4., 8., 12.] {
                let along = (18. + t) * FRAC_1_SQRT_2;
                let here = darkness(&pieces, cx + sx * along, cy + sy * along);
                assert!(
                    here > 0. && here < last,
                    "corner ({cx},{cy}) at {t}: {here}"
                );
                last = here;
            }
            // Just past where the corner meets its edges, on both sides.
            let edge_x = darkness(&pieces, cx + sx * 18.5, cy - sy * 0.5);
            let edge_y = darkness(&pieces, cx - sx * 0.5, cy + sy * 18.5);
            assert!(edge_x > 0.1 && edge_y > 0.1, "{edge_x} {edge_y}");
        }
    }

    #[test]
    fn the_rings_stay_inside_the_margin() {
        for piece in pieces(rect(16., 16., 300., 200.), 18.) {
            match piece {
                Piece::Strip { bounds, alpha } => {
                    assert!(f32::from(bounds.origin.x) >= 0. && f32::from(bounds.origin.y) >= 0.);
                    assert!(f32::from(bounds.origin.x + bounds.size.width) <= 332.);
                    assert!(f32::from(bounds.origin.y + bounds.size.height) <= 232.);
                    assert!(alpha > 0. && alpha < 0.05, "{alpha}");
                }
                Piece::Corner {
                    inner,
                    outer,
                    alpha,
                    ..
                } => {
                    assert_eq!(inner, 18.);
                    assert!(outer <= 18. + MARGIN && outer > inner);
                    assert!(alpha > 0. && alpha < 0.05, "{alpha}");
                }
            }
        }
    }

    #[test]
    fn the_image_stays_where_a_window_of_its_own_size_would_be() {
        let image = rect(300., 200., 640., 400.);
        let window = outset(image, MARGIN);
        assert_eq!(window, rect(284., 184., 672., 432.));
        assert_eq!(inset(window, MARGIN), image);
        assert_eq!(image_rect(image.size, MARGIN), rect(16., 16., 640., 400.));
        // Without a margin the window is the image, as before.
        assert_eq!(outset(image, 0.), image);
        assert_eq!(inset(image, 0.), image);
    }

    #[test]
    fn x11_without_a_compositing_manager_gets_no_margin() {
        assert_eq!(margin_for(true), MARGIN);
        assert_eq!(margin_for(false), 0.);
    }

    #[test]
    fn a_window_smaller_than_its_margin_holds_an_empty_image() {
        assert_eq!(
            image_size(size(px(20.), px(40.)), MARGIN),
            size(px(0.), px(8.))
        );
        assert!(pieces(rect(16., 16., 0., 8.), 18.).is_empty());
    }

    /// Where the window ends below the image (the side the shadow falls to)
    /// the shadow is under 1 % black.
    #[test]
    fn the_margin_holds_the_visible_shadow() {
        assert!(
            profile(Side::Bottom, MARGIN) < 0.01,
            "{}",
            profile(Side::Bottom, MARGIN)
        );
    }

    #[test]
    fn input_shapes_are_in_device_pixels() {
        assert_eq!(
            device_rect(rect(16., 16., 640., 400.), 1.),
            (16, 16, 640, 400)
        );
        assert_eq!(
            device_rect(rect(16., 16., 640., 400.), 2.),
            (32, 32, 1280, 800)
        );
        assert_eq!(device_rect(rect(16., 16., 0., 0.), 1.5), (24, 24, 1, 1));
    }
}
