//! Auto-Scroll on Windows. A synthetic wheel turn goes where a real one
//! would, the window under the pointer, so the wheel only turns while the
//! pointer is inside the region and not over one of Cap's own windows.
//! Points of displays at different scales overlap on Windows, so the
//! pointer is compared in physical pixels.

use scap_targets::DisplayId;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowThreadProcessId, WHEEL_DELTA, WindowFromPoint,
};

use super::Rect;

/// Browsers and most modern apps scroll 100 DIPs per 120 wheel units.
const POINTS_PER_NOTCH: i32 = 100;

fn cursor() -> Option<POINT> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: writes the point.
    (unsafe { GetCursorPos(&mut point) } != 0).then_some(point)
}

/// `local` is in points of `display`; false when the display is gone.
pub fn pointer_inside(display: &DisplayId, local: Rect) -> bool {
    let Some(point) = cursor() else {
        return false;
    };
    let Some(display) = scap_targets::Display::from_id(display) else {
        return false;
    };
    let (Some(physical), Some(logical)) = (display.raw_handle().physical_bounds(), display.logical_size())
    else {
        return false;
    };
    let scale = physical.size().width() / logical.width();
    if !scale.is_finite() || scale <= 0. {
        return false;
    }
    physical_rect_contains(
        (physical.position().x(), physical.position().y()),
        scale,
        local,
        (f64::from(point.x), f64::from(point.y)),
    )
}

fn physical_rect_contains(origin: (f64, f64), scale: f64, local: Rect, point: (f64, f64)) -> bool {
    let left = origin.0 + local.x * scale;
    let top = origin.1 + local.y * scale;
    point.0 >= left
        && point.1 >= top
        && point.0 < left + local.width * scale
        && point.1 < top + local.height * scale
}

/// Click-through panels (the backdrop, the indicator) are passed over by
/// hit testing, so only the chip and the bar count.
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

fn wheel_delta(points: i32) -> i32 {
    -(points * WHEEL_DELTA as i32 / POINTS_PER_NOTCH)
}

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
    use super::{Rect, physical_rect_contains, wheel_delta};

    #[test]
    fn a_hundred_points_down_is_one_notch_toward_the_user() {
        assert_eq!(wheel_delta(100), -120);
        assert_eq!(wheel_delta(300), -360);
        assert_eq!(wheel_delta(40), -48);
    }

    #[test]
    fn the_pointer_is_compared_in_the_regions_own_display_pixels() {
        let local = Rect {
            x: 100.,
            y: 50.,
            width: 400.,
            height: 300.,
        };
        // A 150% display left of the primary: the region spans physical
        // -1770..-1170 across and 75..525 down.
        let origin = (-1920., 0.);
        assert!(physical_rect_contains(origin, 1.5, local, (-1500., 300.)));
        assert!(!physical_rect_contains(origin, 1.5, local, (300., 300.)));
        assert!(!physical_rect_contains(origin, 1.5, local, (-1160., 300.)));
        assert!(physical_rect_contains(origin, 1.5, local, (-1770., 75.)));
    }
}
