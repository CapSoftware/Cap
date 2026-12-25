use std::path::Path;

use anyhow::Context as _;
use image::{DynamicImage, RgbImage, RgbaImage};
use serde_json::{Map, Value};

use crate::store;

pub const BACKGROUND_KEY: &str = "windowScreenshotBackground";
pub const PADDING_KEY: &str = "windowScreenshotPadding";
pub const SHADOW_KEY: &str = "windowScreenshotShadow";
pub const LEGACY_SEEDED_KEY: &str = "windowScreenshotDefaultsSeeded";

pub const PADDING_MAX: u32 = 30;
pub const PADDING_STEP: u32 = 5;
pub const DEFAULT_PADDING: u32 = 10;

pub const SIDECAR_IMAGE: &str = "window.png";
pub const SIDECAR_META: &str = "window-shot.json";
/// The picture the window was placed on, so reopening the shot rebuilds the
/// same background whatever the wallpaper setting or desktop picture is now.
const SIDECAR_WALLPAPER: &str = "window-wallpaper";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    Wallpaper,
    Transparent,
}

impl Background {
    pub fn as_json(self) -> &'static str {
        match self {
            Self::Wallpaper => "wallpaper",
            Self::Transparent => "transparent",
        }
    }

    fn from_json(value: &str) -> Option<Self> {
        match value {
            "wallpaper" => Some(Self::Wallpaper),
            "transparent" => Some(Self::Transparent),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub background: Background,
    pub padding: u32,
    pub shadow: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            background: Background::Wallpaper,
            padding: DEFAULT_PADDING,
            shadow: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        Self::from_section(&store::store_section(store::GENERAL_SETTINGS))
    }

    pub fn from_section(section: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        Self {
            background: section
                .get(BACKGROUND_KEY)
                .and_then(Value::as_str)
                .and_then(Background::from_json)
                .unwrap_or(defaults.background),
            padding: section
                .get(PADDING_KEY)
                .and_then(Value::as_u64)
                .map(|padding| clamp_padding(padding.min(u64::from(u32::MAX)) as u32))
                .unwrap_or(defaults.padding),
            shadow: section
                .get(SHADOW_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(defaults.shadow),
        }
    }

    pub fn default_entries() -> [(&'static str, Value); 3] {
        let defaults = Self::default();
        [
            (BACKGROUND_KEY, Value::from(defaults.background.as_json())),
            (PADDING_KEY, Value::from(defaults.padding)),
            (SHADOW_KEY, Value::from(defaults.shadow)),
        ]
    }

    /// What window screenshots were before these settings: the bare window.
    pub const LEGACY: Self = Self {
        background: Background::Transparent,
        padding: 0,
        shadow: false,
    };

    pub fn with_modifiers(self, modifiers: HeldKeys) -> Self {
        Self {
            background: if modifiers.shift {
                Background::Transparent
            } else {
                self.background
            },
            shadow: self.shadow && !modifiers.option,
            ..self
        }
    }

    pub fn is_bare(&self) -> bool {
        self.background == Background::Transparent && self.padding == 0 && !self.shadow
    }

    pub fn leaves_capture_as_is(&self, has_system_shadow: bool) -> bool {
        self.background == Background::Transparent
            && self.padding == 0
            && (!self.shadow || has_system_shadow)
    }
}

pub fn padding_px(percent: u32, frame: (u32, u32)) -> u32 {
    let shorter = frame.0.min(frame.1) as f32;
    (shorter * percent as f32 / 100.).round() as u32
}

/// People who already use Cap keep the bare window they know until they
/// change it in Settings; new installs get the new defaults. Runs once.
pub fn seed_existing_users() {
    store::update_store_section(store::GENERAL_SETTINGS, seed_section);
}

/// True when `section` changed. Any value already stored wins.
fn seed_section(section: &mut Map<String, Value>) -> bool {
    if section.get(LEGACY_SEEDED_KEY).and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if store::is_existing_install(section) {
        let legacy = Settings::LEGACY;
        for (key, value) in [
            (BACKGROUND_KEY, Value::from(legacy.background.as_json())),
            (PADDING_KEY, Value::from(legacy.padding)),
            (SHADOW_KEY, Value::from(legacy.shadow)),
        ] {
            section.entry(key).or_insert(value);
        }
    }
    section.insert(LEGACY_SEEDED_KEY.into(), Value::Bool(true));
    true
}

pub fn clamp_padding(padding: u32) -> u32 {
    let snapped = (padding + PADDING_STEP / 2) / PADDING_STEP * PADDING_STEP;
    snapped.min(PADDING_MAX)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeldKeys {
    pub shift: bool,
    pub option: bool,
}

/// What is held right now, read from the system rather than from an event so
/// every way into a window capture sees the same keys. Alt is ⌥ on Linux and
/// Windows; Wayland reports nothing held.
pub fn held_keys() -> HeldKeys {
    #[cfg(debug_assertions)]
    if let Some(keys) = *HARNESS_KEYS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return keys;
    }
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceFlagsState(state: i32) -> u64;
        }
        // `kCGEventSourceStateCombinedSessionState`.
        let flags = unsafe { CGEventSourceFlagsState(0) };
        HeldKeys {
            shift: flags & 0x0002_0000 != 0,
            option: flags & 0x0008_0000 != 0,
        }
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_MENU, VK_SHIFT,
        };
        let down = |key: u16| {
            let state = unsafe { GetAsyncKeyState(i32::from(key)) };
            (state as u16) & 0x8000 != 0
        };
        HeldKeys {
            shift: down(VK_SHIFT),
            option: down(VK_MENU),
        }
    }
    #[cfg(target_os = "linux")]
    {
        crate::x11_query::held()
            .map(|held| HeldKeys {
                shift: held.shift,
                option: held.alt,
            })
            .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        HeldKeys::default()
    }
}

#[cfg(debug_assertions)]
static HARNESS_KEYS: std::sync::Mutex<Option<HeldKeys>> = std::sync::Mutex::new(None);

/// `CAP_GPUI_AUTO_WINDOW_SHOT=<app>[+shift][+option],...` (debug builds):
/// capture the frontmost window of each app in turn, four seconds apart,
/// through the same path a click in the picker takes, as if those keys were
/// held. Synthetic clicks do not reach the picker on the test machines.
pub fn drive_from_env(cx: &mut gpui::App) {
    #[cfg(debug_assertions)]
    {
        let Ok(spec) = std::env::var("CAP_GPUI_AUTO_WINDOW_SHOT") else {
            return;
        };
        let shots = parse_harness_spec(&spec);
        cx.spawn(async move |cx| {
            for (app, keys) in shots {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(4))
                    .await;
                let window = scap_targets::Window::list().into_iter().find(|window| {
                    window.owner_name().as_deref() == Some(app.as_str())
                        && window
                            .logical_size()
                            .is_some_and(|size| size.width() > 100. && size.height() > 100.)
                });
                let Some(window) = window else {
                    tracing::error!(app, "CAP_GPUI_AUTO_WINDOW_SHOT: no window");
                    continue;
                };
                tracing::info!(app, ?keys, "CAP_GPUI_AUTO_WINDOW_SHOT");
                *HARNESS_KEYS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(keys);
                cx.update(|cx| {
                    crate::screenshot::take_screenshot(
                        cap_recording::sources::screen_capture::ScreenCaptureTarget::Window {
                            id: window.id(),
                        },
                        cx,
                    )
                });
                *HARNESS_KEYS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        })
        .detach();
    }
    #[cfg(not(debug_assertions))]
    let _ = cx;
}

#[cfg(any(debug_assertions, test))]
fn parse_harness_spec(spec: &str) -> Vec<(String, HeldKeys)> {
    spec.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            let mut parts = item.split('+');
            let app = parts.next().unwrap_or_default().to_string();
            let mut keys = HeldKeys::default();
            for part in parts {
                match part {
                    "shift" => keys.shift = true,
                    "option" | "alt" => keys.option = true,
                    _ => {}
                }
            }
            (app, keys)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowStyle {
    pub sigma: f32,
    pub offset_y: f32,
    pub opacity: f32,
}

impl ShadowStyle {
    pub const POINTS: Self = Self {
        sigma: 14.,
        offset_y: 10.,
        opacity: 0.42,
    };

    pub fn scaled(self, scale: f32) -> Self {
        Self {
            sigma: self.sigma * scale,
            offset_y: self.offset_y * scale,
            ..self
        }
    }

    fn reach(self) -> u32 {
        (self.sigma * 3.).ceil().max(0.) as u32
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Margins {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub window_x: u32,
    pub window_y: u32,
    pub shadow: Margins,
}

pub fn layout(window: (u32, u32), padding_px: u32, drawn_shadow: Option<ShadowStyle>) -> Layout {
    let shadow = drawn_shadow
        .map(|style| {
            let reach = style.reach();
            let offset = style.offset_y.round().max(0.) as u32;
            Margins {
                left: reach,
                right: reach,
                top: reach.saturating_sub(offset),
                bottom: reach + offset,
            }
        })
        .unwrap_or_default();
    Layout {
        width: window.0 + shadow.left + shadow.right + padding_px * 2,
        height: window.1 + shadow.top + shadow.bottom + padding_px * 2,
        window_x: padding_px + shadow.left,
        window_y: padding_px + shadow.top,
        shadow,
    }
}

pub fn compose(
    window: &RgbaImage,
    has_system_shadow: bool,
    frame: (u32, u32),
    scale: f32,
    settings: Settings,
    wallpaper: Option<&RgbImage>,
) -> RgbaImage {
    if settings.is_bare() {
        return window.clone();
    }
    let scale = if scale.is_finite() && scale > 0. {
        scale
    } else {
        1.
    };
    let drawn_shadow =
        (settings.shadow && !has_system_shadow).then(|| ShadowStyle::POINTS.scaled(scale));
    let padding_px = padding_px(settings.padding, frame);
    let layout = layout(window.dimensions(), padding_px, drawn_shadow);

    let mut canvas = match (settings.background, wallpaper) {
        (Background::Wallpaper, Some(wallpaper)) => {
            let filled = cover(wallpaper, layout.width, layout.height);
            image::buffer::ConvertBuffer::convert(&filled)
        }
        _ => RgbaImage::new(layout.width, layout.height),
    };

    if let Some(style) = drawn_shadow {
        draw_shadow(
            &mut canvas,
            (layout.window_x, layout.window_y),
            window.dimensions(),
            style,
        );
    }
    blend_image(&mut canvas, window, layout.window_x, layout.window_y);
    canvas
}

/// The desktop clicked in the window picker, placed the way a window
/// screenshot is: the same padding rule, a drawn shadow (the desktop has no
/// system one) and the chosen background, at the display's scale.
pub fn compose_desktop(
    desktop: DynamicImage,
    display: Option<&scap_targets::DisplayId>,
    settings: Settings,
    wallpaper: &crate::capture_wallpaper::Source,
) -> DynamicImage {
    let desktop = desktop.into_rgba8();
    let scale = display
        .and_then(scap_targets::Display::from_id)
        .and_then(|display| {
            let physical = display.physical_size()?.width();
            let logical = display.logical_size()?.width();
            (logical > 0.).then(|| (physical / logical) as f32)
        })
        .unwrap_or(1.);
    let wallpaper = (settings.background == Background::Wallpaper)
        .then(|| crate::capture_wallpaper::image(wallpaper, display))
        .flatten();
    let frame = desktop.dimensions();
    DynamicImage::ImageRgba8(compose(
        &desktop,
        false,
        frame,
        scale,
        settings,
        wallpaper.as_ref(),
    ))
}

pub fn cover(image: &RgbImage, width: u32, height: u32) -> RgbImage {
    let (source_w, source_h) = image.dimensions();
    if source_w == 0 || source_h == 0 || width == 0 || height == 0 {
        return RgbImage::new(width, height);
    }
    if (source_w, source_h) == (1, 1) {
        return RgbImage::from_pixel(width, height, *image.get_pixel(0, 0));
    }
    let scale = f64::max(
        f64::from(width) / f64::from(source_w),
        f64::from(height) / f64::from(source_h),
    );
    let scaled_w = ((f64::from(source_w) * scale).ceil() as u32).max(width);
    let scaled_h = ((f64::from(source_h) * scale).ceil() as u32).max(height);
    let crop_x = (scaled_w - width) / 2;
    let crop_y = (scaled_h - height) / 2;
    if (scaled_w, scaled_h) == (source_w, source_h) {
        return image::imageops::crop_imm(image, crop_x, crop_y, width, height).to_image();
    }
    resize_triangle_crop(image, scaled_w, scaled_h, crop_x, crop_y, width, height)
}

struct TriangleTaps {
    starts: Vec<usize>,
    offsets: Vec<usize>,
    weights: Vec<f32>,
    min_src: usize,
    max_src: usize,
}

fn build_triangle_taps(
    src_len: u32,
    scaled_len: u32,
    crop_start: u32,
    crop_len: u32,
) -> TriangleTaps {
    let ratio = src_len as f32 / scaled_len as f32;
    let sratio = ratio.max(1.0);
    let taps_per_out = (2.0 * sratio).ceil() as usize + 2;

    let mut starts = Vec::with_capacity(crop_len as usize);
    let mut offsets = Vec::with_capacity(crop_len as usize + 1);
    let mut weights = Vec::with_capacity(crop_len as usize * taps_per_out);
    offsets.push(0);

    let mut min_src = src_len as usize;
    let mut max_src = 0usize;

    for out in crop_start..crop_start + crop_len {
        let input = (out as f32 + 0.5) * ratio;
        let left = ((input - sratio).floor() as i64).clamp(0, i64::from(src_len) - 1) as u32;
        let right =
            ((input + sratio).ceil() as i64).clamp(i64::from(left) + 1, i64::from(src_len)) as u32;
        let center = input - 0.5;

        let w_start = weights.len();
        let mut sum = 0.0f32;
        let mut first = left;
        let mut last = left;
        for i in left..right {
            let dist = ((i as f32 - center) / sratio).abs();
            let w = if dist < 1.0 { 1.0 - dist } else { 0.0 };
            if w > 0.0 {
                if sum == 0.0 {
                    first = i;
                }
                last = i + 1;
                weights.push(w);
                sum += w;
            } else if sum > 0.0 {
                weights.push(0.0);
            }
        }
        while weights.last() == Some(&0.0) {
            weights.pop();
        }
        if sum > 0.0 {
            for w in &mut weights[w_start..] {
                *w /= sum;
            }
        }

        min_src = min_src.min(first as usize);
        max_src = max_src.max(last as usize);
        starts.push(first as usize);
        offsets.push(weights.len());
    }

    TriangleTaps {
        starts,
        offsets,
        weights,
        min_src,
        max_src,
    }
}

fn resize_triangle_crop(
    image: &RgbImage,
    scaled_w: u32,
    scaled_h: u32,
    crop_x: u32,
    crop_y: u32,
    width: u32,
    height: u32,
) -> RgbImage {
    let (source_w, source_h) = image.dimensions();
    let x_taps = build_triangle_taps(source_w, scaled_w, crop_x, width);
    let y_taps = build_triangle_taps(source_h, scaled_h, crop_y, height);

    let src = image.as_raw();
    let src_stride = source_w as usize * 3;
    let min_x = x_taps.min_src;
    let active_w = x_taps.max_src.saturating_sub(min_x);
    let active_bytes = active_w * 3;
    let row_start_byte = min_x * 3;

    let mut vert_row = vec![[0.0f32; 3]; active_w];
    let mut out = vec![0u8; width as usize * height as usize * 3];
    let out_stride = width as usize * 3;

    for out_y in 0..height as usize {
        let top = y_taps.starts[out_y];
        let wy = &y_taps.weights[y_taps.offsets[out_y]..y_taps.offsets[out_y + 1]];
        if let Some((&w0, rest)) = wy.split_first() {
            let src_row_off = top * src_stride + row_start_byte;
            let src_slice = &src[src_row_off..src_row_off + active_bytes];
            for (acc, px) in vert_row.iter_mut().zip(src_slice.chunks_exact(3)) {
                acc[0] = f32::from(px[0]) * w0;
                acc[1] = f32::from(px[1]) * w0;
                acc[2] = f32::from(px[2]) * w0;
            }
            for (k, &w) in rest.iter().enumerate() {
                let src_row_off = (top + k + 1) * src_stride + row_start_byte;
                let src_slice = &src[src_row_off..src_row_off + active_bytes];
                for (acc, px) in vert_row.iter_mut().zip(src_slice.chunks_exact(3)) {
                    acc[0] += f32::from(px[0]) * w;
                    acc[1] += f32::from(px[1]) * w;
                    acc[2] += f32::from(px[2]) * w;
                }
            }
        } else {
            vert_row.fill([0.0; 3]);
        }

        let dst_row = &mut out[out_y * out_stride..(out_y + 1) * out_stride];
        for (out_x, dst_px) in dst_row.chunks_exact_mut(3).enumerate() {
            let left = x_taps.starts[out_x] - min_x;
            let wx = &x_taps.weights[x_taps.offsets[out_x]..x_taps.offsets[out_x + 1]];
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            for (acc, &w) in vert_row[left..left + wx.len()].iter().zip(wx) {
                r += acc[0] * w;
                g += acc[1] * w;
                b += acc[2] * w;
            }
            dst_px[0] = (f64::from(r.clamp(0.0, 255.0)) + 0.5) as u8;
            dst_px[1] = (f64::from(g.clamp(0.0, 255.0)) + 0.5) as u8;
            dst_px[2] = (f64::from(b.clamp(0.0, 255.0)) + 0.5) as u8;
        }
    }

    let mut result = RgbImage::from_raw(width, height, out).unwrap();
    let _ = result.set_color_space(image.color_space());
    result
}

pub fn blend_pixel(dst: &mut [u8; 4], src: [u8; 4]) {
    let src_a = u32::from(src[3]);
    if src_a == 0 {
        return;
    }
    if src_a == 255 {
        *dst = src;
        return;
    }
    let dst_a = u32::from(dst[3]);
    let under = dst_a * (255 - src_a);
    let out_a = src_a * 255 + under;
    if out_a == 0 {
        *dst = [0; 4];
        return;
    }
    for channel in 0..3 {
        let value =
            (u32::from(src[channel]) * src_a * 255 + u32::from(dst[channel]) * under + out_a / 2)
                / out_a;
        dst[channel] = value.min(255) as u8;
    }
    dst[3] = ((out_a + 127) / 255).min(255) as u8;
}

fn blend_image(canvas: &mut RgbaImage, top: &RgbaImage, x: u32, y: u32) {
    let (canvas_w, canvas_h) = canvas.dimensions();
    for (top_x, top_y, pixel) in top.enumerate_pixels() {
        let (cx, cy) = (x + top_x, y + top_y);
        if cx >= canvas_w || cy >= canvas_h {
            continue;
        }
        let dst = canvas.get_pixel_mut(cx, cy);
        blend_pixel(&mut dst.0, pixel.0);
    }
}

pub fn blurred_span(len: u32, start: f32, end: f32, sigma: f32) -> Vec<f32> {
    let sigma = sigma.max(0.01);
    let denom = sigma * std::f32::consts::SQRT_2;
    (0..len)
        .map(|i| {
            let center = i as f32 + 0.5;
            (0.5 * (erf((center - start) / denom) - erf((center - end) / denom))).clamp(0., 1.)
        })
        .collect()
}

fn draw_shadow(canvas: &mut RgbaImage, at: (u32, u32), size: (u32, u32), style: ShadowStyle) {
    let (width, height) = canvas.dimensions();
    let left = at.0 as f32;
    let top = at.1 as f32 + style.offset_y;
    let columns = blurred_span(width, left, left + size.0 as f32, style.sigma);
    let rows = blurred_span(height, top, top + size.1 as f32, style.sigma);
    for (y, row) in rows.iter().enumerate() {
        if *row <= 0. {
            continue;
        }
        for (x, column) in columns.iter().enumerate() {
            let alpha = style.opacity * row * column;
            if alpha < 0.5 / 255. {
                continue;
            }
            let dst = canvas.get_pixel_mut(x as u32, y as u32);
            blend_pixel(&mut dst.0, [0, 0, 0, (alpha * 255.).round() as u8]);
        }
    }
}

/// Abramowitz and Stegun 7.1.26: within 1.5e-7, which is far below one
/// 8-bit step.
pub fn erf(x: f32) -> f32 {
    let sign = if x < 0. { -1. } else { 1. };
    let x = f64::from(x.abs());
    let t = 1. / (1. + 0.327_591_1 * x);
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    sign * (1. - poly * (-x * x).exp()) as f32
}

pub fn window_scale(id: &scap_targets::WindowId) -> f32 {
    scap_targets::Window::from_id(id)
        .and_then(|window| window.display())
        .and_then(|display| {
            let physical = display.physical_size()?.width();
            let logical = display.logical_size()?.width();
            (logical > 0.).then(|| (physical / logical) as f32)
        })
        .unwrap_or(1.)
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SidecarMeta {
    pub background: String,
    pub padding_px: u32,
    pub shadow: bool,
    pub system_shadow: bool,
    pub window_x: u32,
    pub window_y: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_color: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_image: Option<String>,
}

pub struct Sidecar {
    pub window: RgbaImage,
    pub meta: SidecarMeta,
    pub wallpaper: Option<SavedWallpaper>,
}

/// The pixels the window was composed on. A chosen image keeps them exactly
/// (PNG, as decoded, so transparency is flattened the way the capture saw it);
/// the desktop picture is a JPEG, as the editor's own desktop import is.
pub struct SavedWallpaper {
    pixels: RgbImage,
    lossless: bool,
}

impl SavedWallpaper {
    fn file_name(&self) -> String {
        let extension = if self.lossless { "png" } else { "jpg" };
        format!("{SIDECAR_WALLPAPER}.{extension}")
    }

    fn write(&self, path: &Path) -> anyhow::Result<()> {
        let format = if self.lossless {
            image::ImageFormat::Png
        } else {
            image::ImageFormat::Jpeg
        };
        self.pixels.save_with_format(path, format)?;
        Ok(())
    }
}

pub async fn capture(
    target: cap_recording::sources::screen_capture::ScreenCaptureTarget,
    settings: Settings,
    wallpaper: crate::capture_wallpaper::Source,
) -> anyhow::Result<(DynamicImage, Option<Sidecar>)> {
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;

    let ScreenCaptureTarget::Window { id } = &target else {
        anyhow::bail!("not a window");
    };
    let id = id.clone();
    let shot = cap_recording::screenshot::capture_window_screenshot(target, settings.shadow)
        .await
        .context("capturing the window")?;
    compose_captured(id, shot, settings, wallpaper).await
}

pub(crate) async fn compose_captured(
    id: scap_targets::WindowId,
    shot: cap_recording::screenshot::WindowScreenshot,
    settings: Settings,
    wallpaper: crate::capture_wallpaper::Source,
) -> anyhow::Result<(DynamicImage, Option<Sidecar>)> {
    if settings.leaves_capture_as_is(shot.has_system_shadow) {
        return Ok((shot.image, None));
    }

    tokio::task::spawn_blocking(move || {
        let window = shot.image.into_rgba8();
        let scale = window_scale(&id);
        // The system shadow's margins are not part of the window: measure
        // the padding against the window's own frame.
        let frame = if shot.has_system_shadow {
            scap_targets::Window::from_id(&id)
                .and_then(|target| target.logical_size())
                .map(|size| {
                    (
                        (size.width() as f32 * scale).round() as u32,
                        (size.height() as f32 * scale).round() as u32,
                    )
                })
                .unwrap_or(window.dimensions())
        } else {
            window.dimensions()
        };
        let display = scap_targets::Window::from_id(&id)
            .and_then(|window| window.display())
            .map(|display| display.id());
        let source = wallpaper;
        let wallpaper = (settings.background == Background::Wallpaper)
            .then(|| crate::capture_wallpaper::image(&source, display.as_ref()))
            .flatten();
        if settings.background == Background::Wallpaper && wallpaper.is_none() {
            tracing::warn!("no wallpaper to place the window on; using a transparent background");
        }
        let composed = compose(
            &window,
            shot.has_system_shadow,
            frame,
            scale,
            settings,
            wallpaper.as_ref(),
        );
        let drawn_shadow =
            (settings.shadow && !shot.has_system_shadow).then(|| ShadowStyle::POINTS.scaled(scale));
        let padding_px = padding_px(settings.padding, frame);
        let placed = layout(window.dimensions(), padding_px, drawn_shadow);
        let meta = SidecarMeta {
            background: settings.background.as_json().to_string(),
            padding_px,
            shadow: settings.shadow,
            system_shadow: shot.has_system_shadow,
            window_x: placed.window_x,
            window_y: placed.window_y,
            wallpaper_color: None,
            wallpaper_image: None,
        };
        let mut sidecar = Sidecar {
            window,
            meta,
            wallpaper: None,
        };
        if let Some(pixels) = wallpaper {
            match source {
                crate::capture_wallpaper::Source::Color(color) => {
                    sidecar.meta.wallpaper_color = Some(color);
                }
                crate::capture_wallpaper::Source::Image(Some(_)) => {
                    sidecar.wallpaper = Some(SavedWallpaper {
                        pixels,
                        lossless: true,
                    });
                }
                _ => {
                    sidecar.wallpaper = Some(SavedWallpaper {
                        pixels,
                        lossless: false,
                    });
                }
            }
        }
        sidecar.meta.wallpaper_image = sidecar.wallpaper.as_ref().map(SavedWallpaper::file_name);
        (DynamicImage::ImageRgba8(composed), Some(sidecar))
    })
    .await
    .context("the window placement task died")
}

/// The window and its placement are written under temporary names and moved
/// into place whole, the placement last. The wallpaper the placement names is
/// returned to be written after the bundle is handed on: only a later reopen
/// needs it, and the editor falls back to the desktop picture without it.
pub fn write_sidecar(bundle: &Path, sidecar: Sidecar) -> Option<PendingWallpaper> {
    let Sidecar {
        window,
        meta,
        wallpaper,
    } = sidecar;
    let write_window = || -> anyhow::Result<()> {
        let (width, height) = window.dimensions();
        let image_part = bundle.join(format!("{SIDECAR_IMAGE}.part"));
        let file = std::fs::File::create(&image_part)?;
        cap_gpui_kernels::png::write_fast(
            std::io::BufWriter::new(file),
            window.as_raw(),
            width,
            height,
            image::ColorType::Rgba8.into(),
        )?;
        std::fs::rename(&image_part, bundle.join(SIDECAR_IMAGE))?;
        Ok(())
    };
    if let Err(error) = write_window() {
        tracing::warn!("keeping the bare window beside the screenshot failed: {error:#}");
        return None;
    }
    if let Err(error) = write_meta(bundle, &meta) {
        tracing::warn!("keeping the window shot's metadata failed: {error:#}");
        return None;
    }
    let (Some(wallpaper), Some(name)) = (wallpaper, meta.wallpaper_image.clone()) else {
        return None;
    };
    Some(PendingWallpaper {
        bundle: bundle.to_path_buf(),
        name,
        wallpaper,
        meta,
    })
}

fn write_meta(bundle: &Path, meta: &SidecarMeta) -> anyhow::Result<()> {
    let meta_part = bundle.join(format!("{SIDECAR_META}.part"));
    std::fs::write(&meta_part, serde_json::to_vec_pretty(meta)?)?;
    std::fs::rename(&meta_part, bundle.join(SIDECAR_META))?;
    Ok(())
}

pub struct PendingWallpaper {
    bundle: std::path::PathBuf,
    name: String,
    wallpaper: SavedWallpaper,
    meta: SidecarMeta,
}

impl PendingWallpaper {
    /// Moved into place whole; when it cannot be written the placement stops
    /// naming it, so a reopen uses the desktop picture instead of waiting.
    pub fn write(mut self) {
        let path = self.bundle.join(&self.name);
        let pending = self.bundle.join(format!("{}.pending", self.name));
        if let Err(error) = self
            .wallpaper
            .write(&pending)
            .and_then(|()| std::fs::rename(&pending, &path).map_err(Into::into))
        {
            tracing::warn!("keeping the window shot's wallpaper failed: {error:#}");
            let _ = std::fs::remove_file(&pending);
            self.meta.wallpaper_image = None;
            if let Err(error) = write_meta(&self.bundle, &self.meta) {
                tracing::warn!("updating the window shot's metadata failed: {error:#}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wallpaper_lands_after_the_window_and_its_placement() {
        let dir = tempfile::tempdir().unwrap();
        let meta = SidecarMeta {
            background: "wallpaper".into(),
            padding_px: 8,
            shadow: false,
            system_shadow: false,
            window_x: 8,
            window_y: 8,
            wallpaper_color: None,
            wallpaper_image: Some("window-wallpaper.jpg".into()),
        };
        let sidecar = Sidecar {
            window: RgbaImage::from_pixel(40, 30, image::Rgba([9, 9, 9, 255])),
            meta: meta.clone(),
            wallpaper: Some(SavedWallpaper {
                pixels: RgbImage::from_pixel(60, 40, image::Rgb([0, 128, 255])),
                lossless: false,
            }),
        };
        let pending = write_sidecar(dir.path(), sidecar).expect("a wallpaper to write");
        assert!(dir.path().join(SIDECAR_IMAGE).is_file());
        let written: SidecarMeta =
            serde_json::from_slice(&std::fs::read(dir.path().join(SIDECAR_META)).unwrap()).unwrap();
        assert_eq!(written, meta);
        assert!(!dir.path().join("window-wallpaper.jpg").exists());

        pending.write();
        assert!(dir.path().join("window-wallpaper.jpg").is_file());
        assert!(!dir.path().join("window-wallpaper.jpg.pending").exists());
    }

    /// A desktop clicked in the window picker gets the window shot's margin:
    /// the padding share of its shorter side plus the drawn shadow, with the
    /// desktop itself placed inside unchanged.
    #[test]
    fn a_desktop_shot_is_padded_like_a_window_shot() {
        let mut desktop = RgbaImage::new(400, 300);
        desktop.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        let settings = Settings {
            background: Background::Transparent,
            padding: DEFAULT_PADDING,
            shadow: true,
        };
        let composed = compose_desktop(
            DynamicImage::ImageRgba8(desktop),
            None,
            settings,
            &crate::capture_wallpaper::Source::Color([0, 0, 0]),
        )
        .into_rgba8();
        let expected = layout(
            (400, 300),
            padding_px(DEFAULT_PADDING, (400, 300)),
            Some(ShadowStyle::POINTS),
        );
        assert_eq!(composed.dimensions(), (expected.width, expected.height));
        assert!(expected.width > 400 + 2 * padding_px(DEFAULT_PADDING, (400, 300)));
        assert_eq!(
            composed.get_pixel(expected.window_x, expected.window_y),
            &image::Rgba([255, 0, 0, 255])
        );

        let bare = Settings {
            background: Background::Transparent,
            padding: 0,
            shadow: false,
        };
        let untouched = compose_desktop(
            DynamicImage::ImageRgba8(RgbaImage::new(400, 300)),
            None,
            bare,
            &crate::capture_wallpaper::Source::Color([0, 0, 0]),
        );
        assert_eq!((untouched.width(), untouched.height()), (400, 300));
    }

    /// Fresh, onboarded, started but not onboarded: the shared
    /// existing-install test decides who keeps the bare window.
    #[test]
    fn window_defaults_follow_the_shared_install_test() {
        for (name, mut general, existing) in crate::store::install_profiles() {
            assert!(seed_section(&mut general), "{name}");
            assert_eq!(general.contains_key(BACKGROUND_KEY), existing, "{name}");
        }
    }
    use serde_json::json;

    #[test]
    fn existing_users_keep_the_bare_window() {
        let mut existing = section(json!({ "hasCompletedStartup": true, "theme": "dark" }));
        assert!(seed_section(&mut existing));
        let settings = Settings::from_section(&existing);
        assert_eq!(settings, Settings::LEGACY);
        assert!(settings.is_bare());
        assert_eq!(existing["theme"], "dark");
        assert_eq!(existing[LEGACY_SEEDED_KEY], true);

        let mut onboarded = section(json!({ "hasCompletedOnboarding": true }));
        assert!(seed_section(&mut onboarded));
        assert_eq!(Settings::from_section(&onboarded), Settings::LEGACY);
    }

    #[test]
    fn new_installs_get_the_new_defaults() {
        let mut fresh = Map::new();
        assert!(seed_section(&mut fresh));
        assert_eq!(Settings::from_section(&fresh), Settings::default());
        assert_eq!(fresh.len(), 1);

        // Finishing startup afterwards changes nothing: the seed already ran.
        fresh.insert("hasCompletedStartup".into(), Value::Bool(true));
        assert!(!seed_section(&mut fresh));
        assert_eq!(Settings::from_section(&fresh), Settings::default());
    }

    #[test]
    fn the_seed_runs_once_and_never_overrides_a_choice() {
        let mut existing = section(json!({ "hasCompletedStartup": true }));
        assert!(seed_section(&mut existing));
        existing.insert(BACKGROUND_KEY.into(), Value::from("wallpaper"));
        assert!(!seed_section(&mut existing));
        assert_eq!(
            Settings::from_section(&existing).background,
            Background::Wallpaper
        );

        let mut chosen = section(json!({
            "hasCompletedStartup": true,
            SHADOW_KEY: true,
        }));
        assert!(seed_section(&mut chosen));
        let settings = Settings::from_section(&chosen);
        assert!(settings.shadow);
        assert_eq!(settings.background, Background::Transparent);
        assert_eq!(settings.padding, 0);
    }

    #[test]
    fn seeding_writes_the_store_once() {
        let path =
            std::env::temp_dir().join(format!("cap-gpui-window-shot-seed-{}", std::process::id()));
        std::fs::write(
            &path,
            r#"{ "general_settings": { "hasCompletedStartup": true } }"#,
        )
        .unwrap();
        store::set_test_tauri_store_path(Some(path.clone()));

        seed_existing_users();
        assert_eq!(Settings::load(), Settings::LEGACY);
        store::set_store_setting(store::GENERAL_SETTINGS, PADDING_KEY, Value::from(20));
        seed_existing_users();
        assert_eq!(Settings::load().padding, 20);

        store::set_test_tauri_store_path(None);
        let _ = std::fs::remove_file(&path);
    }

    fn section(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn defaults_are_wallpaper_a_third_padding_and_shadow() {
        let settings = Settings::from_section(&Map::new());
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.background, Background::Wallpaper);
        assert_eq!(settings.padding, 10);
        assert!(settings.shadow);
        assert_eq!(PADDING_MAX / settings.padding, 3);
    }

    #[test]
    fn stored_keys_are_read_one_by_one() {
        let settings = Settings::from_section(&section(json!({
            BACKGROUND_KEY: "transparent",
            PADDING_KEY: 20,
            SHADOW_KEY: false,
        })));
        assert_eq!(
            settings,
            Settings {
                background: Background::Transparent,
                padding: 20,
                shadow: false,
            }
        );

        let partly_broken = Settings::from_section(&section(json!({
            BACKGROUND_KEY: "chartreuse",
            PADDING_KEY: "wide",
            SHADOW_KEY: false,
        })));
        assert_eq!(partly_broken.background, Background::Wallpaper);
        assert_eq!(partly_broken.padding, DEFAULT_PADDING);
        assert!(!partly_broken.shadow);
    }

    #[test]
    fn reset_entries_read_back_as_the_defaults() {
        let mut map = Map::new();
        for (key, value) in Settings::default_entries() {
            map.insert(key.to_string(), value);
        }
        assert_eq!(Settings::from_section(&map), Settings::default());
    }

    #[test]
    fn padding_snaps_to_the_slider_stops_and_clamps() {
        assert_eq!(clamp_padding(0), 0);
        assert_eq!(clamp_padding(2), 0);
        assert_eq!(clamp_padding(3), 5);
        assert_eq!(clamp_padding(11), 10);
        assert_eq!(clamp_padding(29), 30);
        assert_eq!(clamp_padding(5000), PADDING_MAX);
        assert_eq!(PADDING_MAX / PADDING_STEP + 1, 7);
        let stored = Settings::from_section(&section(json!({ PADDING_KEY: 9999 })));
        assert_eq!(stored.padding, PADDING_MAX);
    }

    #[test]
    fn shift_means_transparent_and_option_means_no_shadow() {
        let settings = Settings::default();
        let shifted = settings.with_modifiers(HeldKeys {
            shift: true,
            option: false,
        });
        assert_eq!(shifted.background, Background::Transparent);
        assert!(shifted.shadow);
        assert_eq!(shifted.padding, settings.padding);

        let optioned = settings.with_modifiers(HeldKeys {
            shift: false,
            option: true,
        });
        assert_eq!(optioned.background, Background::Wallpaper);
        assert!(!optioned.shadow);

        let off = Settings {
            shadow: false,
            ..settings
        };
        assert!(!off.with_modifiers(HeldKeys::default()).shadow);
    }

    #[test]
    fn layout_pads_each_side_and_makes_room_for_a_drawn_shadow() {
        let bare = layout((100, 50), 0, None);
        assert_eq!(
            (bare.width, bare.height, bare.window_x, bare.window_y),
            (100, 50, 0, 0)
        );

        let padded = layout((100, 50), 30, None);
        assert_eq!(
            (
                padded.width,
                padded.height,
                padded.window_x,
                padded.window_y
            ),
            (160, 110, 30, 30)
        );

        let style = ShadowStyle {
            sigma: 10.,
            offset_y: 6.,
            opacity: 0.5,
        };
        let shadowed = layout((100, 50), 30, Some(style));
        assert_eq!(
            shadowed.shadow,
            Margins {
                left: 30,
                right: 30,
                top: 24,
                bottom: 36
            }
        );
        assert_eq!(shadowed.width, 100 + 60 + 60);
        assert_eq!(shadowed.height, 50 + 60 + 60);
        assert_eq!((shadowed.window_x, shadowed.window_y), (60, 54));
    }

    #[test]
    fn shadow_style_scales_with_the_display() {
        let retina = ShadowStyle::POINTS.scaled(2.);
        assert_eq!(retina.sigma, ShadowStyle::POINTS.sigma * 2.);
        assert_eq!(retina.offset_y, ShadowStyle::POINTS.offset_y * 2.);
        assert_eq!(retina.opacity, ShadowStyle::POINTS.opacity);
    }

    fn window(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, image::Rgba(color))
    }

    #[test]
    fn bare_settings_return_the_window_untouched() {
        let mut win = window(8, 6, [10, 20, 30, 255]);
        win.put_pixel(0, 0, image::Rgba([10, 20, 30, 0]));
        let settings = Settings {
            background: Background::Transparent,
            padding: 0,
            shadow: false,
        };
        assert!(settings.is_bare());
        assert_eq!(compose(&win, false, (8, 6), 2., settings, None), win);
    }

    #[test]
    fn wallpaper_fills_the_padding_and_shows_through_corners() {
        let mut win = window(20, 20, [200, 0, 0, 255]);
        win.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let wallpaper = RgbImage::from_pixel(10, 10, image::Rgb([0, 0, 255]));
        let settings = Settings {
            background: Background::Wallpaper,
            padding: 10,
            shadow: false,
        };
        let out = compose(&win, false, (20, 20), 1., settings, Some(&wallpaper));
        assert_eq!(out.dimensions(), (24, 24));
        assert_eq!(out.get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert_eq!(out.get_pixel(2, 2).0, [0, 0, 255, 255]);
        assert_eq!(out.get_pixel(3, 2).0, [200, 0, 0, 255]);
        assert_eq!(out.get_pixel(12, 12).0, [200, 0, 0, 255]);
    }

    #[test]
    fn only_a_capture_needing_nothing_skips_placement() {
        let transparent = Settings {
            background: Background::Transparent,
            padding: 0,
            shadow: true,
        };
        assert!(transparent.leaves_capture_as_is(true));
        assert!(!transparent.leaves_capture_as_is(false));
        assert!(
            Settings {
                shadow: false,
                ..transparent
            }
            .leaves_capture_as_is(false)
        );
        assert!(
            !Settings {
                padding: 20,
                ..transparent
            }
            .leaves_capture_as_is(true)
        );
        assert!(!Settings::default().leaves_capture_as_is(true));
    }

    #[test]
    fn harness_spec_reads_apps_and_keys() {
        assert_eq!(
            parse_harness_spec("TextEdit, Finder+shift ,Notes+option+shift,"),
            vec![
                ("TextEdit".to_string(), HeldKeys::default()),
                (
                    "Finder".to_string(),
                    HeldKeys {
                        shift: true,
                        option: false
                    }
                ),
                (
                    "Notes".to_string(),
                    HeldKeys {
                        shift: true,
                        option: true
                    }
                ),
            ]
        );
    }

    #[test]
    fn padding_is_a_share_of_the_shorter_side() {
        // The reference measurement: a 1900 x 1410 window at the default.
        assert_eq!(padding_px(DEFAULT_PADDING, (1900, 1410)), 141);
        assert_eq!(padding_px(0, (1900, 1410)), 0);
        assert_eq!(padding_px(PADDING_MAX, (300, 900)), 90);

        let win = window(200, 100, [1, 2, 3, 255]);
        let settings = Settings {
            background: Background::Transparent,
            padding: 10,
            shadow: false,
        };
        assert_eq!(
            compose(&win, false, (200, 100), 2., settings, None).dimensions(),
            (220, 120)
        );
        let shadowed = window(260, 160, [1, 2, 3, 255]);
        let with_shadow = Settings {
            shadow: true,
            ..settings
        };
        assert_eq!(
            compose(&shadowed, true, (200, 100), 2., with_shadow, None).dimensions(),
            (280, 180)
        );
    }

    #[test]
    fn missing_wallpaper_falls_back_to_transparent() {
        let win = window(100, 100, [9, 9, 9, 255]);
        let settings = Settings {
            background: Background::Wallpaper,
            padding: 10,
            shadow: false,
        };
        let out = compose(&win, false, (100, 100), 1., settings, None);
        assert_eq!(out.dimensions(), (120, 120));
        assert_eq!(out.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn a_system_shadow_is_not_drawn_twice() {
        let win = window(20, 20, [255, 255, 255, 255]);
        let settings = Settings {
            background: Background::Transparent,
            padding: 0,
            shadow: true,
        };
        let with_system = compose(&win, true, (20, 20), 1., settings, None);
        assert_eq!(with_system, win);
        let drawn = compose(&win, false, (20, 20), 1., settings, None);
        assert!(drawn.width() > win.width());
        let layout = layout((20, 20), 0, Some(ShadowStyle::POINTS));
        let below = drawn
            .get_pixel(layout.window_x + 10, layout.window_y + 20 + 6)
            .0[3];
        let above = drawn
            .get_pixel(layout.window_x + 10, layout.window_y.saturating_sub(6))
            .0[3];
        assert!(below > above, "below {below}, above {above}");
        assert_eq!(
            drawn.get_pixel(layout.window_x + 5, layout.window_y + 5).0,
            [255, 255, 255, 255]
        );
        assert_eq!(drawn.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn blurred_span_is_full_inside_half_at_the_edge_and_empty_far_away() {
        let span = blurred_span(200, 50., 150., 5.);
        assert!((span[100] - 1.).abs() < 1e-4);
        assert!((span[50] - 0.5).abs() < 0.1, "{}", span[50]);
        assert!(span[0] < 1e-4);
        assert!(span[199] < 1e-4);
        assert!((span[40] - span[159]).abs() < 1e-4);
    }

    #[test]
    fn erf_matches_known_values() {
        assert!(erf(0.).abs() < 1e-6);
        assert!((erf(1.) - 0.842_700_8).abs() < 1e-5);
        assert!((erf(-1.) + 0.842_700_8).abs() < 1e-5);
        assert!((erf(3.) - 0.999_977_9).abs() < 1e-5);
    }

    #[test]
    fn blend_pixel_is_straight_alpha_source_over() {
        let mut dst = [0, 0, 255, 255];
        blend_pixel(&mut dst, [255, 0, 0, 128]);
        assert_eq!(dst[3], 255);
        assert!((i32::from(dst[0]) - 128).abs() <= 1);
        assert!((i32::from(dst[2]) - 127).abs() <= 1);

        let mut empty = [0, 0, 0, 0];
        blend_pixel(&mut empty, [10, 200, 30, 100]);
        assert_eq!(empty, [10, 200, 30, 100]);

        let mut keep = [1, 2, 3, 4];
        blend_pixel(&mut keep, [9, 9, 9, 0]);
        assert_eq!(keep, [1, 2, 3, 4]);
        blend_pixel(&mut keep, [9, 9, 9, 255]);
        assert_eq!(keep, [9, 9, 9, 255]);
    }

    #[test]
    fn cover_fills_and_crops_evenly() {
        let mut wide = RgbImage::new(40, 10);
        for (x, _, pixel) in wide.enumerate_pixels_mut() {
            *pixel = image::Rgb([x as u8, 0, 0]);
        }
        let out = cover(&wide, 10, 10);
        assert_eq!(out.dimensions(), (10, 10));
        let first = out.get_pixel(0, 5).0[0];
        let last = out.get_pixel(9, 5).0[0];
        assert!((14..=16).contains(&first), "{first}");
        assert!((23..=25).contains(&last), "{last}");

        let small = RgbImage::from_pixel(2, 2, image::Rgb([7, 7, 7]));
        assert_eq!(cover(&small, 30, 20).get_pixel(29, 19).0, [7, 7, 7]);
    }

    #[test]
    fn cover_matches_image_resize_and_crop() {
        let cases = [
            (40, 20, 20, 10),
            (64, 16, 20, 16),
            (40, 10, 10, 10),
            (16, 64, 16, 20),
            (40, 30, 20, 30),
            (12, 9, 30, 20),
            (1, 7, 15, 15),
            (7, 1, 15, 15),
            (3, 3, 1, 1),
            (0, 10, 10, 10),
            (10, 10, 0, 10),
        ];
        for (sw, sh, dw, dh) in cases {
            let mut src = RgbImage::new(sw, sh);
            for (x, y, pixel) in src.enumerate_pixels_mut() {
                *pixel = image::Rgb([
                    (x.wrapping_mul(31) ^ y.wrapping_mul(17)) as u8,
                    (x.wrapping_mul(7) + y.wrapping_mul(3)) as u8,
                    (y.wrapping_mul(13) ^ x.wrapping_mul(5)) as u8,
                ]);
            }
            let expected = if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
                RgbImage::new(dw, dh)
            } else {
                let scale = f64::max(f64::from(dw) / f64::from(sw), f64::from(dh) / f64::from(sh));
                let scaled_w = ((f64::from(sw) * scale).ceil() as u32).max(dw);
                let scaled_h = ((f64::from(sh) * scale).ceil() as u32).max(dh);
                let scaled = if (scaled_w, scaled_h) == (sw, sh) {
                    src.clone()
                } else {
                    image::imageops::resize(
                        &src,
                        scaled_w,
                        scaled_h,
                        image::imageops::FilterType::Triangle,
                    )
                };
                image::imageops::crop_imm(&scaled, (scaled_w - dw) / 2, (scaled_h - dh) / 2, dw, dh)
                    .to_image()
            };
            assert_eq!(cover(&src, dw, dh), expected, "{sw}x{sh} -> {dw}x{dh}");
        }
    }

    #[test]
    fn cover_preserves_color_space_and_rounds_below_half_down() {
        let mut src = RgbImage::new(10, 2);
        src.put_pixel(4, 0, image::Rgb([1, 0, 0]));
        assert_eq!(cover(&src, 6, 1).get_pixel(2, 0).0, [0, 0, 0]);

        let mut p3 = RgbImage::from_pixel(8, 6, image::Rgb([40, 80, 120]));
        p3.set_color_space(image::metadata::Cicp::DISPLAY_P3)
            .unwrap();
        let out = cover(&p3, 4, 3);
        assert_eq!(out.color_space(), image::metadata::Cicp::DISPLAY_P3);
    }
}
