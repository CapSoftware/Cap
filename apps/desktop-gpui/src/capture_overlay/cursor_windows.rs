//! The Windows pointer for [`super::snapshot`]: `GetCursorInfo` for the
//! cursor and where it is, drawn with `DrawIconEx` onto black and onto white
//! so colour, alpha and monochrome cursors all come out as premultiplied RGBA.
//!
//! Positions are in the same space `target_frame` uses on Windows: each
//! display's physical pixels divided by that display's own scale.
//!
//! The cursor Windows hands out is made for the system DPI, and Windows
//! scales it on a display whose DPI differs, so it is redrawn at that
//! display's size: from the cursor file's own larger image where it has one
//! (the cursor scheme's file for the standard cursors).

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetObjectW, HBITMAP, HDC,
    MONITOR_DEFAULTTONULL, MonitorFromPoint, SelectObject,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, CopyImage, DI_NORMAL, DestroyCursor, DrawIconEx, GetCursorInfo,
    GetIconInfo, HICON, ICONINFO, IDC_APPSTARTING, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_HELP,
    IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
    IDC_UPARROW, IDC_WAIT, IMAGE_CURSOR, LR_COPYFROMRESOURCE, LR_LOADFROMFILE, LoadCursorW,
    LoadImageW,
};

use super::CursorShot;

/// The largest cursor drawn (the accessibility sizes reach 256 px at 100%).
const MAX_SIDE: i32 = 1024;

/// The standard cursors, with the value the cursor scheme keeps each file
/// under in `HKCU\Control Panel\Cursors`.
const SCHEME: [(windows_sys::core::PCWSTR, &str); 14] = [
    (IDC_ARROW, "Arrow"),
    (IDC_IBEAM, "IBeam"),
    (IDC_WAIT, "Wait"),
    (IDC_CROSS, "Crosshair"),
    (IDC_UPARROW, "UpArrow"),
    (IDC_SIZENWSE, "SizeNWSE"),
    (IDC_SIZENESW, "SizeNESW"),
    (IDC_SIZEWE, "SizeWE"),
    (IDC_SIZENS, "SizeNS"),
    (IDC_SIZEALL, "SizeAll"),
    (IDC_NO, "No"),
    (IDC_HAND, "Hand"),
    (IDC_APPSTARTING, "AppStarting"),
    (IDC_HELP, "Help"),
];

pub fn snapshot() -> Option<CursorShot> {
    let mut info = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        flags: 0,
        hCursor: std::ptr::null_mut(),
        ptScreenPos: POINT { x: 0, y: 0 },
    };
    // SAFETY: `info` is sized for the call.
    if unsafe { GetCursorInfo(&mut info) } == 0
        || info.flags & CURSOR_SHOWING == 0
        || info.hCursor.is_null()
    {
        return None;
    }
    let dpi = dpi_at(info.ptScreenPos);
    let scale = f64::from(dpi) / 96.;
    // SAFETY: plain query.
    let system_dpi = unsafe { GetDpiForSystem() }.max(1);
    let (cursor, owned) = for_display(info.hCursor, dpi, system_dpi);
    let drawn = cursor_geometry(cursor).and_then(|(width, height, hotspot)| {
        let (width, height, hotspot) = if owned.is_some() {
            (width, height, hotspot)
        } else {
            stretched(
                (width, height, hotspot),
                f64::from(dpi) / f64::from(system_dpi),
            )
        };
        render(cursor, width, height).map(|pixels| (width, height, hotspot, pixels))
    });
    if let Some(copy) = owned {
        // SAFETY: the copy CopyImage made for this snapshot.
        unsafe { DestroyCursor(copy) };
    }
    let (width, height, hotspot, pixels) = drawn?;
    let (x, y) = (f64::from(info.ptScreenPos.x), f64::from(info.ptScreenPos.y));
    Some(CursorShot {
        pixels,
        size: (f64::from(width) / scale, f64::from(height) / scale),
        hotspot: (f64::from(hotspot.0) / scale, f64::from(hotspot.1) / scale),
        location: (x / scale, y / scale),
        physical: Some((info.ptScreenPos.x, info.ptScreenPos.y)),
    })
}

fn dpi_at(point: POINT) -> u32 {
    // SAFETY: plain queries.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONULL);
        if monitor.is_null() {
            return 96;
        }
        let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0 || dpi_x == 0 {
            return 96;
        }
        dpi_x
    }
}

/// The cursor as Windows shows it on a display of `dpi`: the same handle
/// when that is the system DPI, else the cursor reloaded at the scaled size
/// from the scheme's file or its own resource (owned, destroyed by the
/// caller), else the same handle for [`stretched`] to draw larger.
fn for_display(cursor: HICON, dpi: u32, system_dpi: u32) -> (HICON, Option<HICON>) {
    if dpi == system_dpi {
        return (cursor, None);
    }
    let Some((width, height, _)) = cursor_geometry(cursor) else {
        return (cursor, None);
    };
    let factor = f64::from(dpi) / f64::from(system_dpi);
    let (width, height) = (scaled(width, factor), scaled(height, factor));
    let from_scheme = scheme_file(cursor).and_then(|path| {
        // SAFETY: a new cursor from the file or null; destroyed by the caller.
        let loaded = unsafe {
            LoadImageW(
                std::ptr::null_mut(),
                path.as_ptr(),
                IMAGE_CURSOR,
                width,
                height,
                LR_LOADFROMFILE,
            )
        };
        sized(loaded, width, height)
    });
    let reloaded = from_scheme.or_else(|| {
        // SAFETY: a new cursor or null; destroyed by the caller.
        let copy = unsafe { CopyImage(cursor, IMAGE_CURSOR, width, height, LR_COPYFROMRESOURCE) };
        sized(copy, width, height)
    });
    match reloaded {
        Some(copy) => (copy, Some(copy)),
        None => (cursor, None),
    }
}

/// `cursor` when it came out at `width` x `height`; destroyed otherwise.
fn sized(cursor: HICON, width: i32, height: i32) -> Option<HICON> {
    if cursor.is_null() {
        return None;
    }
    match cursor_geometry(cursor) {
        Some((w, h, _)) if w == width && h == height => Some(cursor),
        _ => {
            // SAFETY: a cursor made for this snapshot.
            unsafe { DestroyCursor(cursor) };
            None
        }
    }
}

/// The scheme's file for a standard cursor, null-terminated.
fn scheme_file(cursor: HICON) -> Option<Vec<u16>> {
    // SAFETY: the shared system cursors; never destroyed.
    let (_, name) = SCHEME.iter().find(|(id, _)| {
        let shared = unsafe { LoadCursorW(std::ptr::null_mut(), *id) };
        !shared.is_null() && shared == cursor
    })?;
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, value) = (wide(r"Control Panel\Cursors"), wide(name));
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: `buffer` holds `size` bytes; REG_EXPAND_SZ comes back expanded.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    buffer.truncate(end);
    if buffer
        .iter()
        .all(|unit| char::from_u32(u32::from(*unit)).is_some_and(char::is_whitespace))
    {
        return None;
    }
    buffer.push(0);
    Some(buffer)
}

fn scaled(length: i32, factor: f64) -> i32 {
    ((f64::from(length) * factor).round() as i32).clamp(1, MAX_SIDE)
}

fn stretched(
    (width, height, hotspot): (i32, i32, (i32, i32)),
    factor: f64,
) -> (i32, i32, (i32, i32)) {
    if (factor - 1.).abs() < f64::EPSILON {
        return (width, height, hotspot);
    }
    (
        scaled(width, factor),
        scaled(height, factor),
        (
            (f64::from(hotspot.0) * factor).round() as i32,
            (f64::from(hotspot.1) * factor).round() as i32,
        ),
    )
}

/// A monochrome cursor's mask holds the AND and XOR halves stacked.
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

fn pixel_bytes(width: i32, height: i32) -> Option<usize> {
    if width <= 0 || height <= 0 {
        return None;
    }
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

fn draw_on(cursor: HICON, width: i32, height: i32, background: u8) -> Option<Vec<u8>> {
    let len = pixel_bytes(width, height)?;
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
    // SAFETY: a memory DC and a DIB section owned and freed here; `bits`
    // points at `len` bytes while the section lives.
    unsafe {
        let dc: HDC = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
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
        if section.is_null() {
            DeleteDC(dc);
            return None;
        }
        let pixels = std::ptr::NonNull::new(bits.cast::<u8>()).and_then(|bits| {
            let previous = SelectObject(dc, section);
            if previous.is_null() {
                return None;
            }
            std::ptr::write_bytes(bits.as_ptr(), background, len);
            let drawn = DrawIconEx(
                dc,
                0,
                0,
                cursor,
                width,
                height,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            );
            let flushed = GdiFlush();
            let restored = SelectObject(dc, previous);
            if drawn == 0 || flushed == 0 || restored != section {
                return None;
            }
            let mut pixels = Vec::new();
            pixels.try_reserve_exact(len).ok()?;
            pixels.extend_from_slice(std::slice::from_raw_parts(bits.as_ptr(), len));
            Some(pixels)
        });
        // A failed restore leaves the bitmap selected until the DC is gone.
        let deleted_dc = DeleteDC(dc);
        let deleted_section = DeleteObject(section);
        if deleted_dc == 0 || deleted_section == 0 {
            return None;
        }
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::{IDC_ARROW, LoadCursorW, draw_on, pixel_bytes, render, stretched, unmix};

    #[test]
    fn a_failed_draw_returns_no_pixels_and_the_next_cursor_still_draws() {
        assert!(draw_on(std::ptr::null_mut(), 32, 32, 0).is_none());
        let arrow = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
        assert!(!arrow.is_null());
        let pixels = render(arrow, 32, 32).unwrap();
        assert_eq!(pixels.dimensions(), (32, 32));
        assert!(pixels.pixels().any(|pixel| pixel[3] != 0));
    }

    #[test]
    fn a_pointer_bitmap_is_sized_only_for_positive_dimensions() {
        assert_eq!(pixel_bytes(32, 32), Some(4096));
        assert_eq!(pixel_bytes(0, 32), None);
        assert_eq!(pixel_bytes(32, -1), None);
        assert_eq!(pixel_bytes(65_536, 65_536), Some(1 << 34));
    }

    #[test]
    fn a_system_dpi_cursor_grows_by_the_displays_share_of_it() {
        assert_eq!(stretched((32, 32, (0, 0)), 144. / 96.), (48, 48, (0, 0)));
        assert_eq!(
            stretched((32, 32, (16, 16)), 96. / 144.),
            (21, 21, (11, 11))
        );
        assert_eq!(stretched((32, 32, (5, 7)), 1.), (32, 32, (5, 7)));
    }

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
