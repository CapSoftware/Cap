//! Scrolling capture's Windows pieces: where the pointer is, and Auto-Scroll's
//! wheel turns through `SendInput`.
//!
//! A synthetic wheel turn goes where a real one would: the window under the
//! pointer. So Auto-Scroll only turns the wheel while the pointer is inside
//! the region and not over one of Cap's own windows (the Auto-Scroll chip
//! sits in the region); otherwise the session asks for the pointer.

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowThreadProcessId, WHEEL_DELTA, WindowFromPoint,
};

/// One wheel notch scrolls about this many points in browsers and most
/// modern apps (100 DIPs per 120 units).
const POINTS_PER_NOTCH: i32 = 100;

fn cursor() -> Option<POINT> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: writes the point.
    (unsafe { GetCursorPos(&mut point) } != 0).then_some(point)
}

fn scale_at(point: POINT) -> f64 {
    // SAFETY: plain queries.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONULL);
        if monitor.is_null() {
            return 1.;
        }
        let (mut x, mut y) = (0u32, 0u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) != 0 || x == 0 {
            return 1.;
        }
        f64::from(x) / 96.
    }
}

/// The pointer in the space regions use on Windows: each display's pixels
/// over that display's scale.
pub fn cursor_position() -> Option<(f64, f64)> {
    let point = cursor()?;
    let scale = scale_at(point);
    Some((f64::from(point.x) / scale, f64::from(point.y) / scale))
}

/// Whether the window under the pointer is one of Cap's. Click-through
/// panels (the backdrop, the indicator) are passed over by hit testing.
pub fn pointer_over_cap() -> bool {
    let Some(point) = cursor() else {
        return false;
    };
    // SAFETY: plain queries; a null window has no process.
    unsafe {
        let window = WindowFromPoint(point);
        if window.is_null() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        process == std::process::id()
    }
}

/// The wheel amount for scrolling the page down by `points`.
pub fn wheel_delta(points: i32) -> i32 {
    -(points * WHEEL_DELTA as i32 / POINTS_PER_NOTCH)
}

/// Turns the wheel under the pointer to scroll down by about `points`.
/// False (nothing sent) while the pointer is over a Cap window.
pub fn post_scroll(points: i32) -> bool {
    if pointer_over_cap() {
        return false;
    }
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: wheel_delta(points) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: one input, sized for the call.
    unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) == 1 }
}

#[cfg(test)]
mod tests {
    use super::wheel_delta;

    #[test]
    fn a_hundred_points_down_is_one_notch_toward_the_user() {
        assert_eq!(wheel_delta(100), -120);
        assert_eq!(wheel_delta(300), -360);
        assert_eq!(wheel_delta(40), -48);
    }
}
