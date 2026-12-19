//! The pin's shadow on Windows: a click-through layered window kept just
//! under the pin, the same falloff the macOS shadow window draws (28 pt of
//! room, 0.34 black, 7 pt blur, 2 pt down), outside the pin only. A subclass
//! on the pin's window moves, hides and shows it with the pin, and puts it
//! right back under the pin whenever the pin changes place in the z-order.

use std::sync::Once;

use gpui::Window;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowDisplayAffinity, GetWindowRect,
    IsWindowVisible, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, ULW_ALPHA,
    UpdateLayeredWindow, WINDOWPOS, WM_NCDESTROY, WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const SHADOW_MARGIN: f64 = 28.;
const SHADOW_OPACITY: f64 = 0.34;
/// The blur radius the macOS layer uses; its falloff is a Gaussian with half
/// this as its deviation.
const SHADOW_RADIUS: f64 = 7.;
const SHADOW_OFFSET_Y: f64 = 2.;

const SUBCLASS_ID: usize = 0x4341_5053;
const CLASS_NAME: &str = "CapPinShadow";

pub struct ShadowWindow {
    pin: HWND,
    shadow: HWND,
    drawn: Option<(i32, i32, i64, i64)>,
    shown: Option<(u8, bool)>,
}

impl ShadowWindow {
    pub fn attach(window: &Window) -> Option<Self> {
        let pin = crate::platform::window_hwnd(window)? as HWND;
        let shadow = create_window()?;
        // SAFETY: the subclass carries the shadow's handle and is removed
        // when either window goes away.
        let installed =
            unsafe { SetWindowSubclass(pin, Some(follow), SUBCLASS_ID, shadow as usize) };
        if installed == 0 {
            // SAFETY: our own window.
            unsafe { DestroyWindow(shadow) };
            return None;
        }
        place(pin, shadow);
        Some(Self {
            pin,
            shadow,
            drawn: None,
            shown: None,
        })
    }

    /// Hide Pins and Show Pins: the shadow goes with its pin. Showing waits
    /// for the pin itself, which places the shadow again as it appears.
    pub fn set_visible(&self, visible: bool) {
        if visible {
            place(self.pin, self.shadow);
        } else {
            // SAFETY: our own window.
            unsafe { ShowWindow(self.shadow, SW_HIDE) };
        }
    }

    /// The border is drawn inside the pin itself on Windows.
    pub fn update(&mut self, scale: f64, radius: f64, opacity: f32, shadow: bool, _border: bool) {
        let dpi = f64::from(unsafe { GetDpiForWindow(self.pin) }.max(96)) / 96.;
        let Some((x, y, width, height)) = window_rect(self.pin) else {
            return;
        };
        let margin = (SHADOW_MARGIN * dpi).round() as i32;
        let key = (
            width,
            height,
            (scale * 1000.).round() as i64,
            (radius * dpi * 100.).round() as i64,
        );
        let alpha = (f64::from(opacity.clamp(0., 1.)) * 255.).round() as u8;
        let redraw = self.drawn != Some(key);
        if !redraw && self.shown == Some((alpha, shadow)) {
            return;
        }
        let size = SIZE {
            cx: width + 2 * margin,
            cy: height + 2 * margin,
        };
        let origin = POINT {
            x: x - margin,
            y: y - margin,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: if shadow { alpha } else { 0 },
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        if redraw {
            let pixels = shadow_pixels(
                (size.cx, size.cy),
                margin,
                (width, height),
                scale,
                radius * dpi,
                dpi,
            );
            if push(self.shadow, origin, size, &pixels, &blend) {
                self.drawn = Some(key);
            }
        } else {
            // SAFETY: only the constant alpha changes; no new surface.
            unsafe {
                UpdateLayeredWindow(
                    self.shadow,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    &blend,
                    ULW_ALPHA,
                );
            }
        }
        self.shown = Some((alpha, shadow));
        place(self.pin, self.shadow);
    }
}

impl Drop for ShadowWindow {
    fn drop(&mut self) {
        // SAFETY: removes our own subclass and window; both calls are no-ops
        // when the pin already took them down.
        unsafe {
            RemoveWindowSubclass(self.pin, Some(follow), SUBCLASS_ID);
            DestroyWindow(self.shadow);
        }
    }
}

fn create_window() -> Option<HWND> {
    static REGISTER: Once = Once::new();
    let class: Vec<u16> = CLASS_NAME.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a plain window class with the default procedure, registered once.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
        });
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        (!hwnd.is_null()).then_some(hwnd)
    }
}

fn window_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut rect = unsafe { std::mem::zeroed() };
    // SAFETY: writes the rectangle.
    (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some((
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    ))
}

fn place(pin: HWND, shadow: HWND) {
    // SAFETY: plain window calls on live handles.
    unsafe {
        let mut affinity = 0;
        if GetWindowDisplayAffinity(pin, &mut affinity) != 0 {
            let mut current = 0;
            GetWindowDisplayAffinity(shadow, &mut current);
            if current != affinity {
                SetWindowDisplayAffinity(shadow, affinity);
            }
        }
        if IsWindowVisible(pin) == 0 {
            ShowWindow(shadow, SW_HIDE);
            return;
        }
        let dpi = f64::from(GetDpiForWindow(pin).max(96)) / 96.;
        let margin = (SHADOW_MARGIN * dpi).round() as i32;
        let Some((x, y, width, height)) = window_rect(pin) else {
            return;
        };
        let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let current = window_rect(shadow);
        if current
            == Some((
                x - margin,
                y - margin,
                width + 2 * margin,
                height + 2 * margin,
            ))
        {
            flags |= SWP_NOMOVE | SWP_NOSIZE;
        }
        SetWindowPos(
            shadow,
            pin,
            x - margin,
            y - margin,
            width + 2 * margin,
            height + 2 * margin,
            flags,
        );
    }
}

unsafe extern "system" fn follow(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let shadow = data as HWND;
    match message {
        WM_WINDOWPOSCHANGED => {
            // SAFETY: Windows hands a WINDOWPOS with this message.
            let pos = unsafe { &*(lparam as *const WINDOWPOS) };
            // The shadow's own reordering under the pin also lands here.
            if pos.hwndInsertAfter != shadow {
                place(hwnd, shadow);
            }
        }
        WM_NCDESTROY => unsafe {
            RemoveWindowSubclass(hwnd, Some(follow), SUBCLASS_ID);
            DestroyWindow(shadow);
        },
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn shadow_pixels(
    size: (i32, i32),
    margin: i32,
    pin: (i32, i32),
    scale: f64,
    radius: f64,
    dpi: f64,
) -> Vec<u8> {
    let (width, height) = (size.0.max(1) as usize, size.1.max(1) as usize);
    let mut out = vec![0u8; width * height * 4];
    let (w, h) = (f64::from(pin.0) * scale, f64::from(pin.1) * scale);
    let (cx, cy) = (
        f64::from(margin) + f64::from(pin.0) / 2.,
        f64::from(margin) + f64::from(pin.1) / 2.,
    );
    let half = (w / 2., h / 2.);
    let radius = radius.min(half.0).min(half.1).max(0.);
    let sigma = (SHADOW_RADIUS / 2. * dpi).max(0.5);
    let offset = SHADOW_OFFSET_Y * dpi;
    // Inside the pin's straight vertical span, every pixel of a row that
    // crosses the pin is under it: only the two side bands need work.
    let inner = (
        (cx - (half.0 - radius)).ceil().max(0.) as usize,
        ((cx + (half.0 - radius)).floor().max(0.) as usize).min(width),
    );
    let mut straight_row = None;
    for y in 0..height {
        let py = y as f64 + 0.5 - cy;
        // Rows repeat only where both the pin and its offset shadow have straight sides.
        if py.abs().max((py - offset).abs()) <= half.1 - radius {
            let start = y * width * 4;
            if let Some(source) = straight_row {
                let left = inner.0.min(width) * 4;
                let right = inner.1 * 4;
                out.copy_within(source..source + left, start);
                out.copy_within(source + right..source + width * 4, start + right);
                continue;
            }
            straight_row = Some(start);
        }
        let crosses = py.abs() < half.1;
        for x in 0..width {
            if crosses && x >= inner.0 && x < inner.1 {
                continue;
            }
            let px = x as f64 + 0.5 - cx;
            // Only outside the pin itself: under a faded pin nothing shows through.
            if rounded_distance(px, py, half, radius) <= 0. {
                continue;
            }
            let distance = rounded_distance(px, py - offset, half, radius);
            let alpha = SHADOW_OPACITY * coverage(distance, sigma);
            let a = (alpha * 255.).round().clamp(0., 255.) as u8;
            out[(y * width + x) * 4 + 3] = a;
        }
    }
    out
}

fn rounded_distance(x: f64, y: f64, half: (f64, f64), radius: f64) -> f64 {
    let qx = x.abs() - (half.0 - radius);
    let qy = y.abs() - (half.1 - radius);
    let outside = (qx.max(0.).powi(2) + qy.max(0.).powi(2)).sqrt();
    outside + qx.max(qy).min(0.) - radius
}

fn coverage(distance: f64, sigma: f64) -> f64 {
    0.5 * erfc(distance / (sigma * std::f64::consts::SQRT_2))
}

/// Complementary error function (Numerical Recipes' `erfcc`, |error| < 1.2e-7).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1. / (1. + 0.5 * z);
    let r = t
        * (-z * z - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    if x >= 0. { r } else { 2. - r }
}

fn push(shadow: HWND, origin: POINT, size: SIZE, pixels: &[u8], blend: &BLENDFUNCTION) -> bool {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.cx,
            biHeight: -size.cy,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    };
    // SAFETY: a memory DC and DIB section owned and freed here; `bits` holds
    // exactly `pixels.len()` bytes.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return false;
        }
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let section = CreateDIBSection(
            dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if section.is_null() || bits.is_null() {
            DeleteDC(dc);
            return false;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
        let previous = SelectObject(dc, section);
        let source = POINT { x: 0, y: 0 };
        let done = UpdateLayeredWindow(
            shadow,
            std::ptr::null_mut(),
            &origin,
            &size,
            dc,
            &source,
            0,
            blend,
            ULW_ALPHA,
        );
        SelectObject(dc, previous);
        DeleteObject(section);
        DeleteDC(dc);
        done != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_falloff_is_half_at_the_edge_and_gone_by_the_margin() {
        let sigma = SHADOW_RADIUS / 2.;
        assert!((coverage(0., sigma) - 0.5).abs() < 1e-6);
        assert!(coverage(SHADOW_MARGIN - SHADOW_OFFSET_Y, sigma) < 1e-6);
        assert!(coverage(-20., sigma) > 0.999);
    }

    #[test]
    fn nothing_is_drawn_under_the_pin_and_the_shadow_sits_lower() {
        let (pin, margin) = ((100, 60), 28);
        let size = (pin.0 + 2 * margin, pin.1 + 2 * margin);
        let pixels = shadow_pixels(size, margin, pin, 1., 10., 1.);
        let alpha = |x: i32, y: i32| pixels[((y * size.0 + x) * 4 + 3) as usize];
        // Inside the pin: nothing.
        assert_eq!(alpha(margin + 50, margin + 30), 0);
        // Just below the pin is darker than just above it (2 pt down).
        let below = alpha(margin + 50, margin + pin.1 + 1);
        let above = alpha(margin + 50, margin - 2);
        assert!(below > above, "below {below} above {above}");
        // Corners of the window: clear.
        assert_eq!(alpha(0, 0), 0);
        // Colour channels stay black.
        assert!(
            pixels
                .chunks_exact(4)
                .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
        );
    }

    #[test]
    fn shadow_rows_match_the_distance_field_through_both_corner_transitions() {
        let (pin, margin) = ((97, 131), 35);
        let size = (pin.0 + 2 * margin, pin.1 + 2 * margin);
        for (scale, radius) in [(1., 0.), (0.875, 13.5), (1., 48.5)] {
            let pixels = shadow_pixels(size, margin, pin, scale, radius, 1.25);
            let half = (f64::from(pin.0) * scale / 2., f64::from(pin.1) * scale / 2.);
            for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let x = (i % size.0 as usize) as f64 + 0.5 - f64::from(size.0) / 2.;
                let y = (i / size.0 as usize) as f64 + 0.5 - f64::from(size.1) / 2.;
                let expected = if rounded_distance(x, y, half, radius) <= 0. {
                    0
                } else {
                    let d = rounded_distance(x, y - SHADOW_OFFSET_Y * 1.25, half, radius);
                    (SHADOW_OPACITY * coverage(d, SHADOW_RADIUS / 2. * 1.25) * 255.).round() as u8
                };
                assert_eq!(pixel[3], expected, "at {x},{y} scale {scale}");
            }
        }
    }

    #[test]
    #[ignore = "manual pin shadow benchmark"]
    fn benchmark_pin_shadow() {
        let mut times = [0; 21];
        for time in &mut times {
            let start = std::time::Instant::now();
            let pixels = shadow_pixels((1030, 610), 35, (960, 540), 1., 12.5, 1.25);
            *time = start.elapsed().as_micros();
            std::hint::black_box(pixels);
        }
        times.sort_unstable();
        eprintln!("pin shadow {} us", times[10]);
    }

    #[test]
    fn the_rounded_distance_is_signed() {
        assert!(rounded_distance(0., 0., (50., 30.), 10.) < 0.);
        assert!((rounded_distance(60., 0., (50., 30.), 10.) - 10.).abs() < 1e-9);
    }
}
