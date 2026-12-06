//! Phone and tablet frames drawn around a device recording.
//!
//! A device frame is drawn in up to five parts so each can use the shared
//! composite pipeline the way it needs: the body (band, glass and bezel)
//! sits behind the video and carries the card shadow; one strip per edge
//! holds the hardware buttons, drawn over that shadow; and the camera cutout
//! (Dynamic Island, notch or punch hole) is drawn over the video. Geometry is
//! in device units scaled by the recording's on-screen height, so the frame
//! hugs whatever the capture's real proportions are.

use cap_project::{
    DeviceButton, DeviceCutout, DeviceEdge, DeviceFamily, DeviceFinish, DeviceMaterial, DeviceSpec,
};

use crate::frame_chrome::ChromeInsets;

pub const BEZEL_BLACK: &str = "#060607";
const SCREEN_RADIUS_SQUIRCLE_SCALE: f64 = 1.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePart {
    Body,
    Edge(DeviceEdge),
    Cutout,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

/// Where each part of the frame sits, in the same units as the content rect
/// it was computed from.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceLayout {
    pub landscape: bool,
    pub scale: f64,
    pub content: Rect,
    pub body: Rect,
    pub body_radius: f64,
    pub screen_radius: f64,
    pub edges: Vec<(DeviceEdge, Rect)>,
    pub cutout: Option<Rect>,
}

pub fn is_landscape(content_aspect: f64) -> bool {
    content_aspect > 1.0
}

fn screen_height_units(spec: &DeviceSpec, landscape: bool) -> f64 {
    if landscape {
        spec.screen.0
    } else {
        spec.screen.1
    }
}

fn protrusion(spec: &DeviceSpec) -> f64 {
    if spec.family.is_tablet() {
        (spec.band * 0.5).max(2.0)
    } else {
        (spec.band * 0.42).max(2.4)
    }
}

fn overlap(spec: &DeviceSpec) -> f64 {
    spec.band * 0.35
}

/// The screen edge an edge of the device faces in the given orientation. In
/// landscape the device is turned a quarter counter-clockwise, so its top
/// edge faces left.
pub fn placed_edge(edge: DeviceEdge, landscape: bool) -> PlacedEdge {
    match (edge, landscape) {
        (DeviceEdge::Left, false) => PlacedEdge::Left,
        (DeviceEdge::Right, false) => PlacedEdge::Right,
        (DeviceEdge::Top, false) => PlacedEdge::Top,
        (DeviceEdge::Left, true) => PlacedEdge::Bottom,
        (DeviceEdge::Right, true) => PlacedEdge::Top,
        (DeviceEdge::Top, true) => PlacedEdge::Left,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacedEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl PlacedEdge {
    fn horizontal_axis(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

fn button_axes(spec: &DeviceSpec, landscape: bool) -> (bool, bool) {
    let mut x = false;
    let mut y = false;
    for button in spec.buttons {
        if placed_edge(button.edge, landscape).horizontal_axis() {
            x = true;
        } else {
            y = true;
        }
    }
    (x, y)
}

/// Frame insets as fractions of the recording's on-screen height. Each axis
/// is symmetric so the device stays centred where the bare video would be.
pub fn device_insets(spec: &DeviceSpec, landscape: bool) -> ChromeInsets {
    let units = screen_height_units(spec, landscape);
    let border = spec.bezel + spec.band;
    let chin = spec.chin;
    let p = protrusion(spec);
    let (button_x, button_y) = button_axes(spec, landscape);
    let (along_x, along_y) = if landscape {
        (border + chin, border)
    } else {
        (border, border + chin)
    };
    let x = (along_x + if button_x { p } else { 0.0 }) / units;
    let y = (along_y + if button_y { p } else { 0.0 }) / units;
    ChromeInsets {
        top: y,
        right: x,
        bottom: y,
        left: x,
    }
}

pub fn device_layout(spec: &DeviceSpec, content: Rect) -> DeviceLayout {
    let landscape = is_landscape(content.w / content.h.max(f64::EPSILON));
    let scale = content.h / screen_height_units(spec, landscape);
    let border = (spec.bezel + spec.band) * scale;
    let chin = spec.chin * scale;
    let (pad_x, pad_y) = if landscape {
        (border + chin, border)
    } else {
        (border, border + chin)
    };
    let body = Rect {
        x: content.x - pad_x,
        y: content.y - pad_y,
        w: content.w + pad_x * 2.0,
        h: content.h + pad_y * 2.0,
    };
    let p = protrusion(spec) * scale;
    let inner = overlap(spec) * scale;

    let mut edges = Vec::new();
    for edge in [DeviceEdge::Left, DeviceEdge::Right, DeviceEdge::Top] {
        if !spec.buttons.iter().any(|b| b.edge == edge) {
            continue;
        }
        let rect = match placed_edge(edge, landscape) {
            PlacedEdge::Left => Rect {
                x: body.x - p,
                y: body.y,
                w: p + inner,
                h: body.h,
            },
            PlacedEdge::Right => Rect {
                x: body.right() - inner,
                y: body.y,
                w: p + inner,
                h: body.h,
            },
            PlacedEdge::Top => Rect {
                x: body.x,
                y: body.y - p,
                w: body.w,
                h: p + inner,
            },
            PlacedEdge::Bottom => Rect {
                x: body.x,
                y: body.bottom() - inner,
                w: body.w,
                h: p + inner,
            },
        };
        edges.push((edge, rect));
    }

    let cutout = cutout_rect(spec, content, scale, landscape);

    DeviceLayout {
        landscape,
        scale,
        content,
        body,
        body_radius: spec.body_radius() * scale,
        screen_radius: spec.screen_radius * scale,
        edges,
        cutout,
    }
}

fn cutout_size(cutout: DeviceCutout) -> Option<(f64, f64, f64)> {
    match cutout {
        DeviceCutout::None => None,
        DeviceCutout::DynamicIsland { width, height, top } => Some((width, height, top)),
        DeviceCutout::Notch { width, height } => Some((width * 1.12, height, 0.0)),
        DeviceCutout::PunchHole { diameter, top } => Some((diameter, diameter, top)),
    }
}

fn cutout_rect(spec: &DeviceSpec, content: Rect, scale: f64, landscape: bool) -> Option<Rect> {
    let (w, h, top) = cutout_size(spec.cutout)?;
    let margin = 2.0 * scale;
    let (w, h, top) = (
        w * scale + margin * 2.0,
        h * scale + margin * 2.0,
        top * scale,
    );
    Some(if landscape {
        Rect {
            x: content.x + top - margin,
            y: content.y + (content.h - w) / 2.0,
            w: h,
            h: w,
        }
    } else {
        Rect {
            x: content.x + (content.w - w) / 2.0,
            y: content.y + top - margin,
            w,
            h,
        }
    })
}

/// Corner radius and style for the composite shader's rounded-rect clip of
/// the video, so the recording takes the shape of the device's panel.
pub fn screen_clip(spec: &DeviceSpec, screen_radius: f64) -> (f64, bool) {
    if apple_corners(spec) {
        (screen_radius * SCREEN_RADIUS_SQUIRCLE_SCALE, true)
    } else {
        (screen_radius, false)
    }
}

pub fn body_clip(spec: &DeviceSpec, body_radius: f64) -> (f64, bool) {
    screen_clip(spec, body_radius)
}

fn apple_corners(spec: &DeviceSpec) -> bool {
    matches!(spec.family, DeviceFamily::Iphone | DeviceFamily::Ipad)
}

#[derive(Clone, Copy)]
struct Rgb(f64, f64, f64);

impl Rgb {
    fn from(c: [u8; 3]) -> Self {
        Self(c[0] as f64, c[1] as f64, c[2] as f64)
    }

    fn mix(self, other: Rgb, t: f64) -> Rgb {
        Rgb(
            self.0 + (other.0 - self.0) * t,
            self.1 + (other.1 - self.1) * t,
            self.2 + (other.2 - self.2) * t,
        )
    }

    fn luma(self) -> f64 {
        (0.2126 * self.0 + 0.7152 * self.1 + 0.0722 * self.2) / 255.0
    }

    fn hex(self) -> String {
        let c = |v: f64| v.round().clamp(0.0, 255.0) as u8;
        format!("#{:02X}{:02X}{:02X}", c(self.0), c(self.1), c(self.2))
    }
}

const WHITE: Rgb = Rgb(255.0, 255.0, 255.0);
const BLACK: Rgb = Rgb(0.0, 0.0, 0.0);

struct Metal {
    base: Rgb,
    light: Rgb,
    lighter: Rgb,
    shade: Rgb,
    deep: Rgb,
    specular: f64,
}

fn metal(finish: &DeviceFinish, material: DeviceMaterial) -> Metal {
    let base = Rgb::from(finish.color);
    let dark = base.luma() < 0.35;
    let (lift, specular, sink) = match material {
        DeviceMaterial::Steel => (0.62, 0.85, 0.5),
        DeviceMaterial::Titanium => (0.42, 0.5, 0.38),
        DeviceMaterial::Aluminium => (0.34, 0.42, 0.32),
    };
    let lift = if dark { lift * 0.75 } else { lift };
    Metal {
        base,
        light: base.mix(WHITE, lift * 0.55),
        lighter: base.mix(WHITE, lift),
        shade: base.mix(BLACK, sink * if dark { 0.55 } else { 0.42 }),
        deep: base.mix(BLACK, sink * if dark { 0.9 } else { 0.7 }),
        specular,
    }
}

/// A rounded rectangle path. Apple devices use continuous ("squircle")
/// corners, built from the three-cubic approximation of the shape the
/// platform draws; other devices use circular arcs.
pub fn rounded_rect_path(x: f64, y: f64, w: f64, h: f64, r: f64, continuous: bool) -> String {
    if r <= 0.0 {
        return format!("M {x} {y} H {} V {} H {x} Z", x + w, y + h);
    }
    if !continuous {
        let r = r.min(w / 2.0).min(h / 2.0);
        return format!(
            "M {} {y} H {} A {r} {r} 0 0 1 {} {} V {} A {r} {r} 0 0 1 {} {} H {} A {r} {r} 0 0 1 {x} {} V {} A {r} {r} 0 0 1 {} {y} Z",
            x + r,
            x + w - r,
            x + w,
            y + r,
            y + h - r,
            x + w - r,
            y + h,
            x + r,
            y + h - r,
            y + r,
            x + r,
        );
    }
    let r = r.min(w / 2.0 / 1.52866).min(h / 2.0 / 1.52866);
    let k = [
        1.52866, 1.08849, 0.86840, 0.63149, 0.07491, 0.37282, 0.16906,
    ];
    let k: Vec<f64> = k.iter().map(|v| v * r).collect();
    let (l, t, rr, b) = (x, y, x + w, y + h);
    let mut d = String::new();
    d.push_str(&format!("M {} {} ", l + k[0], t));
    d.push_str(&format!("L {} {} ", rr - k[0], t));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        rr - k[1],
        t,
        rr - k[2],
        t,
        rr - k[3],
        t + k[4]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        rr - k[5],
        t + k[6],
        rr - k[6],
        t + k[5],
        rr - k[4],
        t + k[3]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        rr,
        t + k[2],
        rr,
        t + k[1],
        rr,
        t + k[0]
    ));
    d.push_str(&format!("L {} {} ", rr, b - k[0]));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        rr,
        b - k[1],
        rr,
        b - k[2],
        rr - k[4],
        b - k[3]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        rr - k[6],
        b - k[5],
        rr - k[5],
        b - k[6],
        rr - k[3],
        b - k[4]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        rr - k[2],
        b,
        rr - k[1],
        b,
        rr - k[0],
        b
    ));
    d.push_str(&format!("L {} {} ", l + k[0], b));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        l + k[1],
        b,
        l + k[2],
        b,
        l + k[3],
        b - k[4]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        l + k[5],
        b - k[6],
        l + k[6],
        b - k[5],
        l + k[4],
        b - k[3]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        l,
        b - k[2],
        l,
        b - k[1],
        l,
        b - k[0]
    ));
    d.push_str(&format!("L {} {} ", l, t + k[0]));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        l,
        t + k[1],
        l,
        t + k[2],
        l + k[4],
        t + k[3]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} ",
        l + k[6],
        t + k[5],
        l + k[5],
        t + k[6],
        l + k[3],
        t + k[4]
    ));
    d.push_str(&format!(
        "C {} {} {} {} {} {} Z",
        l + k[2],
        t,
        l + k[1],
        t,
        l + k[0],
        t
    ));
    d
}

/// Wraps portrait-space drawing so it lands in a landscape texture turned a
/// quarter counter-clockwise (the device's top edge on the left).
fn oriented(svg_w: f64, svg_h: f64, landscape: bool, defs: &str, body: &str) -> String {
    let group = if landscape {
        format!(r#"<g transform="translate(0 {svg_h}) rotate(-90)">{body}</g>"#)
    } else {
        format!("<g>{body}</g>")
    };
    format!(
        r#"<svg width="{svg_w}" height="{svg_h}" viewBox="0 0 {svg_w} {svg_h}" xmlns="http://www.w3.org/2000/svg"><defs>{defs}</defs>{group}</svg>"#
    )
}

/// The device body: metal band, black glass and bezel, plus the details that
/// live on the bezel (earpiece and home button on older iPhones, the front
/// camera on iPads). `w`×`h` is the texture size of the body rect in its
/// placed orientation; `scale` is texture pixels per device unit.
pub fn body_svg(
    spec: &DeviceSpec,
    finish: &DeviceFinish,
    landscape: bool,
    w: f64,
    h: f64,
    scale: f64,
) -> String {
    let (pw, ph) = if landscape { (h, w) } else { (w, h) };
    let continuous = apple_corners(spec);
    let metal = metal(finish, spec.material);
    let band = spec.band * scale;
    let r = spec.body_radius() * scale;
    let glass_r = (r - band).max(0.0);
    let hair = (scale * 0.35).max(0.75);

    let outer = rounded_rect_path(0.0, 0.0, pw, ph, r, continuous);
    let glass = rounded_rect_path(
        band,
        band,
        pw - band * 2.0,
        ph - band * 2.0,
        glass_r,
        continuous,
    );
    let band_ring = format!("{outer} {glass}");
    let glass_edge = rounded_rect_path(
        band + hair * 0.5,
        band + hair * 0.5,
        pw - band * 2.0 - hair,
        ph - band * 2.0 - hair,
        (glass_r - hair * 0.5).max(0.0),
        continuous,
    );
    let rim = rounded_rect_path(
        hair * 0.5,
        hair * 0.5,
        pw - hair,
        ph - hair,
        (r - hair * 0.5).max(0.0),
        continuous,
    );
    let chamfer_inset = band * 0.42;
    let chamfer = rounded_rect_path(
        chamfer_inset,
        chamfer_inset,
        pw - chamfer_inset * 2.0,
        ph - chamfer_inset * 2.0,
        (r - chamfer_inset).max(0.0),
        continuous,
    );

    let edge_frac = (band / pw).min(0.2);
    let edge_frac_v = (band / ph).min(0.2);
    let spec_alpha = metal.specular;

    let defs = format!(
        concat!(
            r##"<linearGradient id="bandV" x1="0" y1="0" x2="0" y2="1">"##,
            r##"<stop offset="0" stop-color="{lighter}"/>"##,
            r##"<stop offset="0.12" stop-color="{light}"/>"##,
            r##"<stop offset="0.5" stop-color="{base}"/>"##,
            r##"<stop offset="0.88" stop-color="{shade}"/>"##,
            r##"<stop offset="1" stop-color="{deep}"/>"##,
            "</linearGradient>",
            r##"<linearGradient id="bandH" x1="0" y1="0" x2="1" y2="0">"##,
            r##"<stop offset="0" stop-color="{deep}" stop-opacity="0.55"/>"##,
            r##"<stop offset="{e1}" stop-color="{lighter}" stop-opacity="{spec_alpha}"/>"##,
            r##"<stop offset="{e2}" stop-color="{base}" stop-opacity="0"/>"##,
            r##"<stop offset="{e3}" stop-color="{base}" stop-opacity="0"/>"##,
            r##"<stop offset="{e4}" stop-color="{lighter}" stop-opacity="{spec_alpha_r}"/>"##,
            r##"<stop offset="1" stop-color="{deep}" stop-opacity="0.6"/>"##,
            "</linearGradient>",
            r##"<linearGradient id="bandTop" x1="0" y1="0" x2="0" y2="1">"##,
            r##"<stop offset="0" stop-color="{lighter}" stop-opacity="{spec_alpha}"/>"##,
            r##"<stop offset="{v1}" stop-color="{base}" stop-opacity="0"/>"##,
            r##"<stop offset="{v2}" stop-color="{base}" stop-opacity="0"/>"##,
            r##"<stop offset="1" stop-color="{deep}" stop-opacity="0.45"/>"##,
            "</linearGradient>",
            r##"<linearGradient id="rimLight" x1="0" y1="0" x2="0" y2="1">"##,
            r##"<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.55"/>"##,
            r##"<stop offset="0.25" stop-color="#FFFFFF" stop-opacity="0.18"/>"##,
            r##"<stop offset="1" stop-color="#FFFFFF" stop-opacity="0.08"/>"##,
            "</linearGradient>",
            r##"<radialGradient id="glassSheen" cx="0.18" cy="0.04" r="0.9">"##,
            r##"<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.07"/>"##,
            r##"<stop offset="0.6" stop-color="#FFFFFF" stop-opacity="0.015"/>"##,
            r##"<stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>"##,
            "</radialGradient>",
        ),
        lighter = metal.lighter.hex(),
        light = metal.light.hex(),
        base = metal.base.hex(),
        shade = metal.shade.hex(),
        deep = metal.deep.hex(),
        spec_alpha = spec_alpha,
        spec_alpha_r = spec_alpha * 0.7,
        e1 = edge_frac * 0.45,
        e2 = edge_frac * 1.05,
        e3 = 1.0 - edge_frac * 1.05,
        e4 = 1.0 - edge_frac * 0.45,
        v1 = edge_frac_v * 1.1,
        v2 = 1.0 - edge_frac_v * 1.1,
    );

    let mut body = String::new();
    body.push_str(&format!(
        r##"<path d="{band_ring}" fill-rule="evenodd" fill="url(#bandV)"/>"##
    ));
    body.push_str(&format!(
        r##"<path d="{band_ring}" fill-rule="evenodd" fill="url(#bandH)"/>"##
    ));
    body.push_str(&format!(
        r##"<path d="{band_ring}" fill-rule="evenodd" fill="url(#bandTop)"/>"##
    ));
    body.push_str(&format!(
        r##"<path d="{chamfer}" fill="none" stroke="{lighter}" stroke-opacity="{alpha}" stroke-width="{width}"/>"##,
        lighter = metal.lighter.hex(),
        alpha = 0.35 * metal.specular,
        width = (band * 0.12).max(hair),
    ));
    body.push_str(&format!(r##"<path d="{glass}" fill="{BEZEL_BLACK}"/>"##));
    body.push_str(&format!(r##"<path d="{glass}" fill="url(#glassSheen)"/>"##));
    body.push_str(&format!(
        r##"<path d="{glass_edge}" fill="none" stroke="#FFFFFF" stroke-opacity="0.09" stroke-width="{hair}"/>"##
    ));
    body.push_str(&format!(
        r##"<path d="{rim}" fill="none" stroke="url(#rimLight)" stroke-width="{hair}"/>"##
    ));
    body.push_str(&format!(
        r##"<path d="{outer}" fill="none" stroke="#000000" stroke-opacity="0.38" stroke-width="{hair}"/>"##
    ));

    body.push_str(&bezel_details(spec, pw, ph, scale));

    oriented(w, h, landscape, &defs, &body)
}

fn lens(cx: f64, cy: f64, r: f64) -> String {
    format!(
        concat!(
            r##"<circle cx="{cx}" cy="{cy}" r="{r}" fill="#0C0D12"/>"##,
            r##"<circle cx="{cx}" cy="{cy}" r="{inner}" fill="#151A28"/>"##,
            r##"<circle cx="{hx}" cy="{hy}" r="{hr}" fill="#7C8FC4" fill-opacity="0.35"/>"##,
        ),
        cx = cx,
        cy = cy,
        r = r,
        inner = r * 0.55,
        hx = cx - r * 0.22,
        hy = cy - r * 0.22,
        hr = (r * 0.16).max(0.5),
    )
}

fn bezel_details(spec: &DeviceSpec, pw: f64, ph: f64, scale: f64) -> String {
    let mut out = String::new();
    if spec.home_button {
        let border = (spec.bezel + spec.band) * scale;
        let chin = spec.chin * scale;
        let top_mid = border + chin * 0.5;
        let slot_w = 52.0 * scale;
        let slot_h = 6.0 * scale;
        out.push_str(&format!(
            r##"<rect x="{x}" y="{y}" width="{slot_w}" height="{slot_h}" rx="{rx}" fill="#1B1C20"/>"##,
            x = (pw - slot_w) / 2.0,
            y = top_mid - slot_h / 2.0,
            rx = slot_h / 2.0,
        ));
        out.push_str(&lens(pw / 2.0 - slot_w * 0.95, top_mid, 4.6 * scale));
        let home_r = chin * 0.33;
        let home_cy = ph - border - chin * 0.5;
        out.push_str(&format!(
            r##"<circle cx="{cx}" cy="{cy}" r="{r}" fill="none" stroke="#3A3B40" stroke-width="{sw}"/>"##,
            cx = pw / 2.0,
            cy = home_cy,
            r = home_r,
            sw = (1.6 * scale).max(1.0),
        ));
    } else if spec.family == DeviceFamily::Ipad {
        let side_camera = !matches!(spec.id, "ipad-pro-11" | "ipad-pro-12-9" | "ipad-mini");
        let r = 3.2 * scale;
        let bezel_mid = (spec.band + spec.bezel * 0.5) * scale;
        if side_camera {
            out.push_str(&lens(pw - bezel_mid, ph / 2.0, r));
        } else {
            out.push_str(&lens(pw / 2.0, bezel_mid, r));
        }
    } else if spec.family == DeviceFamily::AndroidTablet {
        let bezel_mid = (spec.band + spec.bezel * 0.5) * scale;
        out.push_str(&lens(pw / 2.0, bezel_mid, 3.2 * scale));
    }
    out
}

/// Buttons on one edge, drawn into a strip `w`×`h` texture pixels that spans
/// the body's full length along that edge.
pub fn edge_svg(
    spec: &DeviceSpec,
    finish: &DeviceFinish,
    edge: DeviceEdge,
    landscape: bool,
    w: f64,
    h: f64,
    scale: f64,
) -> String {
    let metal = metal(finish, spec.material);
    let placed = placed_edge(edge, landscape);
    let p = protrusion(spec) * scale;
    let inner = overlap(spec) * scale;
    let along = if placed.horizontal_axis() { h } else { w };
    let thick = p + inner;
    let buttons: Vec<&DeviceButton> = spec.buttons.iter().filter(|b| b.edge == edge).collect();

    let reverse = matches!(
        (edge, landscape),
        (DeviceEdge::Left, true) | (DeviceEdge::Top, true)
    );

    let (x1, y1, x2, y2) = match placed {
        PlacedEdge::Left => (0.0, 0.0, 1.0, 0.0),
        PlacedEdge::Right => (1.0, 0.0, 0.0, 0.0),
        PlacedEdge::Top => (0.0, 0.0, 0.0, 1.0),
        PlacedEdge::Bottom => (0.0, 1.0, 0.0, 0.0),
    };
    let defs = format!(
        concat!(
            r##"<linearGradient id="btn" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}">"##,
            r##"<stop offset="0" stop-color="{deep}"/>"##,
            r##"<stop offset="0.28" stop-color="{shade}"/>"##,
            r##"<stop offset="0.55" stop-color="{lighter}"/>"##,
            r##"<stop offset="0.8" stop-color="{base}"/>"##,
            r##"<stop offset="1" stop-color="{shade}"/>"##,
            "</linearGradient>",
        ),
        x1 = x1,
        y1 = y1,
        x2 = x2,
        y2 = y2,
        deep = metal.deep.hex(),
        shade = metal.shade.hex(),
        lighter = metal.lighter.hex(),
        base = metal.base.hex(),
    );

    let radius = p * 0.85;
    let mut body = String::new();
    for button in buttons {
        let (mut a, mut b) = (button.start * along, button.end * along);
        if reverse {
            (a, b) = (along - b, along - a);
        }
        let (x, y, bw, bh) = match placed {
            PlacedEdge::Left => (0.0, a, thick + radius, b - a),
            PlacedEdge::Right => (-radius, a, thick + radius, b - a),
            PlacedEdge::Top => (a, 0.0, b - a, thick + radius),
            PlacedEdge::Bottom => (a, -radius, b - a, thick + radius),
        };
        body.push_str(&format!(
            r##"<rect x="{x}" y="{y}" width="{bw}" height="{bh}" rx="{radius}" fill="url(#btn)"/>"##
        ));
        body.push_str(&format!(
            r##"<rect x="{x}" y="{y}" width="{bw}" height="{bh}" rx="{radius}" fill="none" stroke="#000000" stroke-opacity="0.28" stroke-width="{sw}"/>"##,
            sw = (scale * 0.3).max(0.6),
        ));
    }
    format!(
        r#"<svg width="{w}" height="{h}" viewBox="0 0 {w} {h}" xmlns="http://www.w3.org/2000/svg"><defs>{defs}</defs>{body}</svg>"#
    )
}

/// The camera cutout over the top of the screen, drawn into a `w`×`h`
/// texture that covers the cutout's rect from [`device_layout`].
pub fn cutout_svg(
    spec: &DeviceSpec,
    landscape: bool,
    w: f64,
    h: f64,
    scale: f64,
) -> Option<String> {
    let pw = if landscape { h } else { w };
    let margin = 2.0 * scale;
    let body = match spec.cutout {
        DeviceCutout::None => return None,
        DeviceCutout::DynamicIsland { width, height, .. } => {
            let (iw, ih) = (width * scale, height * scale);
            let x = (pw - iw) / 2.0;
            let y = margin;
            let lens_r = ih * 0.25;
            format!(
                r##"<rect x="{x}" y="{y}" width="{iw}" height="{ih}" rx="{rx}" fill="#000000"/>{lens}"##,
                rx = ih / 2.0,
                lens = lens(x + iw - ih * 0.5, y + ih * 0.5, lens_r),
            )
        }
        DeviceCutout::Notch { width, height } => {
            let (nw, nh) = (width * scale, height * scale);
            let x0 = (pw - nw) / 2.0;
            let x1 = x0 + nw;
            let y0 = margin;
            let s = nh * 0.2;
            let r = nh * 0.62;
            let d = format!(
                "M {a} {y0} Q {x0} {y0} {x0} {b} L {x0} {c} Q {x0} {e} {f} {e} L {g} {e} Q {x1} {e} {x1} {c} L {x1} {b} Q {x1} {y0} {h2} {y0} Z",
                a = x0 - s,
                b = y0 + s,
                c = y0 + nh - r,
                e = y0 + nh,
                f = x0 + r,
                g = x1 - r,
                h2 = x1 + s,
            );
            let top_cover = format!(
                r##"<rect x="{x}" y="0" width="{wd}" height="{y0}" fill="#000000"/>"##,
                x = x0 - s,
                wd = nw + s * 2.0,
            );
            let slot_w = nw * 0.29;
            let slot_h = nh * 0.15;
            format!(
                r##"{top_cover}<path d="{d}" fill="#000000"/><rect x="{sx}" y="{sy}" width="{slot_w}" height="{slot_h}" rx="{srx}" fill="#17181C"/>{lens}"##,
                sx = (pw - slot_w) / 2.0,
                sy = y0 + nh * 0.24,
                srx = slot_h / 2.0,
                lens = lens(pw / 2.0 + nw * 0.24, y0 + nh * 0.42, nh * 0.16),
            )
        }
        DeviceCutout::PunchHole { diameter, .. } => {
            let r = diameter * scale / 2.0;
            let cx = pw / 2.0;
            let cy = margin + r;
            format!(
                r##"<circle cx="{cx}" cy="{cy}" r="{r}" fill="#000000"/>{lens}"##,
                lens = lens(cx, cy, r * 0.62),
            )
        }
    };
    Some(oriented(w, h, landscape, "", &body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{DEVICE_SPECS, device_spec};

    fn content(w: f64, h: f64) -> Rect {
        Rect {
            x: 100.0,
            y: 50.0,
            w,
            h,
        }
    }

    #[test]
    fn insets_match_layout() {
        for spec in DEVICE_SPECS {
            for landscape in [false, true] {
                let (w, h) = if landscape {
                    (spec.screen.1, spec.screen.0)
                } else {
                    spec.screen
                };
                let c = content(w * 2.0, h * 2.0);
                let layout = device_layout(spec, c);
                assert_eq!(layout.landscape, landscape, "{}", spec.id);
                let insets = device_insets(spec, landscape);
                let mut left = c.x - layout.body.x;
                let mut top = c.y - layout.body.y;
                for (_, rect) in &layout.edges {
                    left = left.max(c.x - rect.x);
                    top = top.max(c.y - rect.y);
                }
                assert!(
                    (insets.left * c.h - left).abs() < 1e-6 || insets.left * c.h > left,
                    "{}",
                    spec.id
                );
                assert!(
                    (insets.top * c.h - top).abs() < 1e-6 || insets.top * c.h > top,
                    "{}",
                    spec.id
                );
            }
        }
    }

    #[test]
    fn buttons_stay_inside_their_strip() {
        let spec = device_spec("iphone-16-pro").unwrap();
        let layout = device_layout(spec, content(402.0, 874.0));
        assert_eq!(layout.edges.len(), 2);
        let (_, left) = layout
            .edges
            .iter()
            .find(|(e, _)| *e == DeviceEdge::Left)
            .unwrap();
        assert!(left.x < layout.body.x);
        assert!(left.right() > layout.body.x);
    }

    #[test]
    fn landscape_turns_the_top_edge_left() {
        let spec = device_spec("iphone-16-pro").unwrap();
        let layout = device_layout(spec, content(874.0, 402.0));
        assert!(layout.landscape);
        let cutout = layout.cutout.unwrap();
        assert!(cutout.x < layout.content.x + 40.0);
        assert!(cutout.h > cutout.w);
    }

    #[test]
    fn every_device_rasterizes() {
        for spec in DEVICE_SPECS {
            for landscape in [false, true] {
                let finish = &spec.finishes[0];
                let svg = body_svg(spec, finish, landscape, 300.0, 600.0, 0.6);
                assert!(
                    crate::frame_chrome::rasterize_svg(&svg, 300, 600).is_some(),
                    "{}",
                    spec.id
                );
                for edge in [DeviceEdge::Left, DeviceEdge::Right, DeviceEdge::Top] {
                    let svg = edge_svg(spec, finish, edge, landscape, 20.0, 600.0, 0.6);
                    assert!(crate::frame_chrome::rasterize_svg(&svg, 20, 600).is_some());
                }
                if let Some(svg) = cutout_svg(spec, landscape, 80.0, 30.0, 0.6) {
                    assert!(crate::frame_chrome::rasterize_svg(&svg, 80, 30).is_some());
                }
            }
        }
    }
}
