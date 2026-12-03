//! The Windows pointer for [`super::snapshot`]: `GetCursorInfo` for the
//! cursor and where it is, drawn with `DrawIconEx` onto black and onto white
//! so colour, alpha and monochrome cursors all come out as premultiplied RGBA.
//!
//! Positions are in the same space `target_frame` uses on Windows: each
//! display's physical pixels divided by that display's own scale.

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetObjectW, HBITMAP, HDC, MONITOR_DEFAULTTONULL, MonitorFromPoint,
    SelectObject,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, HICON, ICONINFO,
};

use super::CursorShot;

/// The largest cursor drawn (the accessibility sizes reach 256 px at 100%).
const MAX_SIDE: i32 = 1024;

pub fn snapshot() -> Option<CursorShot> {
    let mut info = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        flags: 0,
        hCursor: std::ptr::null_mut(),
        ptScreenPos: POINT { x: 0, y: 0 },
    };
    // SAFETY: `info` is sized for the call.
    if unsafe { GetCursorInfo(&mut info) } == 0 || info.flags & CURSOR_SHOWING == 0 || info.hCursor.is_null()
    {
        return None;
    }
    let scale = scale_at(info.ptScreenPos);
    let (width, height, hotspot) = cursor_geometry(info.hCursor)?;
    let pixels = render(info.hCursor, width, height)?;
    let (x, y) = (f64::from(info.ptScreenPos.x), f64::from(info.ptScreenPos.y));
    Some(CursorShot {
        pixels,
        size: (f64::from(width) / scale, f64::from(height) / scale),
        hotspot: (f64::from(hotspot.0) / scale, f64::from(hotspot.1) / scale),
        location: (x / scale, y / scale),
        physical: Some((info.ptScreenPos.x, info.ptScreenPos.y)),
    })
}

/// The scale of the display under `point`, 1 when it cannot be read.
fn scale_at(point: POINT) -> f64 {
    // SAFETY: plain queries.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONULL);
        if monitor.is_null() {
            return 1.;
        }
        let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0 || dpi_x == 0 {
            return 1.;
        }
        f64::from(dpi_x) / 96.
    }
}

/// The cursor's size in pixels and its hotspot, from its bitmaps. A
/// monochrome cursor's mask holds the AND and XOR halves stacked.
fn cursor_geometry(cursor: HICON) -> Option<(i32, i32, (i32, i32))> {
    let mut icon = ICONINFO {
        fIcon: 0,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: std::ptr::null_mut(),
        hbmColor: std::ptr::null_mut(),
    };
    // SAFETY: GetIconInfo hands us copies of both bitmaps, deleted below.
    if unsafe { GetIconInfo(cursor, &mut icon) } == 0 {
        return None;
    }
    let size = |bitmap: HBITMAP| -> Option<(i32, i32)> {
        if bitmap.is_null() {
            return None;
        }
        // SAFETY: zeroed BITMAP is a valid out value.
        let mut header: BITMAP = unsafe { std::mem::zeroed() };
        let read = unsafe {
            GetObjectW(
                bitmap,
                std::mem::size_of::<BITMAP>() as i32,
                (&mut header as *mut BITMAP).cast(),
            )
        };
        (read != 0).then_some((header.bmWidth, header.bmHeight))
    };
    let geometry = match size(icon.hbmColor) {
        Some(color) => Some(color),
        None => size(icon.hbmMask).map(|(width, height)| (width, height / 2)),
    };
    // SAFETY: the copies GetIconInfo made.
    unsafe {
        if !icon.hbmColor.is_null() {
            DeleteObject(icon.hbmColor);
        }
        if !icon.hbmMask.is_null() {
            DeleteObject(icon.hbmMask);
        }
    }
    let (width, height) = geometry?;
    if width <= 0 || height <= 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    Some((width, height, (icon.xHotspot as i32, icon.yHotspot as i32)))
}

/// Draws the cursor onto black and onto white: where both agree the pixel is
/// opaque, the difference gives its alpha, and a pixel that turns white on
/// black and black on white (the inverting parts of monochrome cursors, like
/// the text beam) is drawn opaque black, as it reads on a light page.
fn render(cursor: HICON, width: i32, height: i32) -> Option<image::RgbaImage> {
    let on_black = draw_on(cursor, width, height, 0x00)?;
    let on_white = draw_on(cursor, width, height, 0xFF)?;
    let mut out = image::RgbaImage::new(width as u32, height as u32);
    for (index, pixel) in out.pixels_mut().enumerate() {
        let at = index * 4;
        let black = [on_black[at + 2], on_black[at + 1], on_black[at]];
        let white = [on_white[at + 2], on_white[at + 1], on_white[at]];
        *pixel = image::Rgba(unmix(black, white));
    }
    Some(out)
}

/// Premultiplied RGBA from one pixel drawn over black and over white.
fn unmix(black: [u8; 3], white: [u8; 3]) -> [u8; 4] {
    let inverted = (0..3).all(|channel| white[channel] < black[channel]);
    if inverted {
        return [0, 0, 0, 255];
    }
    let coverage = (0..3)
        .map(|channel| 255 - (i32::from(white[channel]) - i32::from(black[channel])).clamp(0, 255))
        .max()
        .unwrap_or(0) as u8;
    if coverage == 0 {
        return [0; 4];
    }
    // Over black, the drawn colour is already premultiplied by its coverage.
    [
        black[0].min(coverage),
        black[1].min(coverage),
        black[2].min(coverage),
        coverage,
    ]
}

/// The cursor drawn with `DrawIconEx` over a `background`-filled 32-bit
/// top-down DIB, as BGRA bytes.
fn draw_on(cursor: HICON, width: i32, height: i32, background: u8) -> Option<Vec<u8>> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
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
    let len = (width * height * 4) as usize;
    // SAFETY: a memory DC and a DIB section owned and freed here; `bits`
    // points at `len` bytes while the section lives.
    unsafe {
        let dc: HDC = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let section = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if section.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let previous = SelectObject(dc, section);
        std::ptr::write_bytes(bits.cast::<u8>(), background, len);
        let drawn = DrawIconEx(dc, 0, 0, cursor, width, height, 0, std::ptr::null_mut(), DI_NORMAL);
        let pixels = (drawn != 0).then(|| std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec());
        SelectObject(dc, previous);
        DeleteObject(section);
        DeleteDC(dc);
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::unmix;

    #[test]
    fn opaque_pixels_keep_their_colour() {
        assert_eq!(unmix([10, 20, 30], [10, 20, 30]), [10, 20, 30, 255]);
    }

    #[test]
    fn transparent_pixels_vanish() {
        assert_eq!(unmix([0, 0, 0], [255, 255, 255]), [0, 0, 0, 0]);
    }

    #[test]
    fn half_covered_black_is_half_alpha() {
        assert_eq!(unmix([0, 0, 0], [128, 128, 128]), [0, 0, 0, 127]);
    }

    #[test]
    fn inverting_pixels_draw_black() {
        assert_eq!(unmix([255, 255, 255], [0, 0, 0]), [0, 0, 0, 255]);
    }
}
