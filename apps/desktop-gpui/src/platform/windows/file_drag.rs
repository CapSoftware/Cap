//! Dragging a file out of Cap into other apps (Explorer, chat apps, browsers).
//!
//! The drag is the shell's own: the file's shell item hands over its data
//! object (file list, shell id list, file contents), and `SHDoDragDrop`
//! runs the OLE drag loop with the system drop source. That loop is modal,
//! and gpui's window procedures run inside it, so it must not start while a
//! gpui handler has the app borrowed. A zero-delay thread timer starts it
//! from the message loop instead, a few milliseconds after the mouse event
//! that asked for it, with the button still held.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject};
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE};
use windows::Win32::UI::Shell::{
    BHID_DataObject, CLSID_DragDropHelper, IDragSourceHelper, IShellItem, SHCreateItemFromParsingName,
    SHDRAGIMAGE, SHDoDragDrop,
};
use windows::core::HSTRING;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{DragDetect, GetAsyncKeyState, VK_LBUTTON, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, GetWindowThreadProcessId, KillTimer, SM_SWAPBUTTON,
    SetTimer, WindowFromPoint,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    pub dropped: bool,
    pub alt: bool,
}

/// Drawn at `size` logical pixels, centred on the pointer. Without one the
/// shell draws the file's icon.
pub struct Picture<'a> {
    pub path: &'a Path,
    pub size: (f64, f64),
}

struct Request {
    hwnd: isize,
    file: PathBuf,
    picture: Option<(PathBuf, (f64, f64))>,
    wait_for_move: Option<(i32, i32)>,
    on_end: Box<dyn FnOnce(Ended)>,
}

thread_local! {
    static PENDING: RefCell<Option<Request>> = const { RefCell::new(None) };
    static TIMER: Cell<usize> = const { Cell::new(0) };
}

/// With `wait_for_move` the drag starts only once the pointer leaves the
/// system drag rectangle, so a plain click does not drop the file in place.
pub fn begin(
    hwnd: isize,
    file: &Path,
    picture: Option<Picture<'_>>,
    wait_for_move: bool,
    on_end: impl FnOnce(Ended) + 'static,
) -> bool {
    if !primary_button_down() || !file.exists() {
        return false;
    }
    if PENDING.with(|pending| pending.borrow().is_some()) {
        return false;
    }
    let start = wait_for_move.then(cursor).flatten();
    PENDING.with(|pending| {
        *pending.borrow_mut() = Some(Request {
            hwnd,
            file: file.to_path_buf(),
            picture: picture.map(|picture| (picture.path.to_path_buf(), picture.size)),
            wait_for_move: start,
            on_end: Box::new(on_end),
        })
    });
    // SAFETY: a thread timer with no window; `run_pending` kills it.
    let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, 0, Some(run_pending)) };
    if timer == 0 {
        PENDING.with(|pending| pending.borrow_mut().take());
        return false;
    }
    TIMER.with(|cell| cell.set(timer));
    true
}

unsafe extern "system" fn run_pending(_hwnd: windows_sys::Win32::Foundation::HWND, _msg: u32, id: usize, _time: u32) {
    // SAFETY: the timer this callback was set up with.
    unsafe { KillTimer(std::ptr::null_mut(), id) };
    TIMER.with(|cell| cell.set(0));
    let Some(request) = PENDING.with(|pending| pending.borrow_mut().take()) else {
        return;
    };
    let ended = run(&request);
    tracing::info!(?ended, file = %request.file.display(), "file drag out ended");
    (request.on_end)(ended);
}

fn run(request: &Request) -> Ended {
    if !primary_button_down() {
        return Ended::default();
    }
    if let Some((x, y)) = request.wait_for_move {
        // SAFETY: plain value arguments; returns once the button is released
        // or the pointer leaves the drag rectangle.
        let moved = unsafe { DragDetect(request.hwnd as _, windows_sys::Win32::Foundation::POINT { x, y }) };
        if moved == 0 {
            return Ended::default();
        }
    }
    match drag(request) {
        Ok(effect) => {
            let dropped = effect != DROPEFFECT_NONE && !over_own_window();
            Ended {
                dropped,
                alt: key_down(VK_MENU),
            }
        }
        Err(error) => {
            tracing::warn!(%error, "file drag out did not start");
            Ended::default()
        }
    }
}

fn drag(request: &Request) -> windows::core::Result<DROPEFFECT> {
    // SAFETY: COM calls on the UI thread, which gpui set up with OleInitialize.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(request.file.as_path()), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        if let Some((path, size)) = &request.picture
            && let Err(error) = set_picture(&data, path, *size, request.hwnd)
        {
            tracing::debug!(%error, "drag picture not set; the shell draws the file icon");
        }
        SHDoDragDrop(Some(HWND(request.hwnd as _)), &data, None, DROPEFFECT_COPY)
    }
}

unsafe fn set_picture(data: &IDataObject, path: &Path, size: (f64, f64), hwnd: isize) -> Result<(), String> {
    let helper: IDragSourceHelper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }
        .map_err(|error| error.to_string())?;
    let scale = window_scale(hwnd);
    let width = ((size.0 * scale).round() as u32).clamp(1, 1024);
    let height = ((size.1 * scale).round() as u32).clamp(1, 1024);
    let image = image::open(path).map_err(|error| error.to_string())?;
    let image = image::imageops::resize(
        &image.into_rgba8(),
        width,
        height,
        image::imageops::FilterType::Triangle,
    );
    let bitmap = unsafe { premultiplied_bitmap(&image) }.ok_or("no bitmap")?;
    let picture = SHDRAGIMAGE {
        sizeDragImage: SIZE {
            cx: width as i32,
            cy: height as i32,
        },
        ptOffset: POINT {
            x: width as i32 / 2,
            y: height as i32 / 2,
        },
        hbmpDragImage: bitmap,
        // CLR_NONE: the bitmap's alpha is used.
        crColorKey: COLORREF(0xFFFF_FFFF),
    };
    // On success the drag-image manager owns the bitmap.
    if let Err(error) = unsafe { helper.InitializeFromBitmap(&picture, data) } {
        let _ = unsafe { DeleteObject(bitmap.into()) };
        return Err(error.to_string());
    }
    Ok(())
}

unsafe fn premultiplied_bitmap(image: &image::RgbaImage) -> Option<HBITMAP> {
    let (width, height) = image.dimensions();
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative: rows top to bottom.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if bits.is_null() {
        let _ = unsafe { DeleteObject(bitmap.into()) };
        return None;
    }
    let len = (width * height * 4) as usize;
    // SAFETY: CreateDIBSection allocated width * height 32-bit pixels at `bits`.
    let out = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), len) };
    write_drag_pixels(image, out);
    Some(bitmap)
}

fn write_drag_pixels(image: &image::RgbaImage, out: &mut [u8]) {
    if cap_gpui_kernels::screenshot::is_opaque(image.as_raw()) {
        for (dst, &[r, g, b, a]) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(image.as_raw().as_chunks::<4>().0)
        {
            *dst = [b, g, r, a];
        }
        return;
    }
    for (to, from) in out.as_chunks_mut::<4>().0.iter_mut().zip(image.pixels()) {
        let [r, g, b, a] = from.0;
        let premultiply = |channel: u8| ((u16::from(channel) * u16::from(a) + 127) / 255) as u8;
        to.copy_from_slice(&[premultiply(b), premultiply(g), premultiply(r), a]);
    }
}

fn window_scale(hwnd: isize) -> f64 {
    // SAFETY: a plain query on a window handle; 0 when it is gone.
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd as _) };
    if dpi == 0 { 1. } else { f64::from(dpi) / 96. }
}

/// A drop on one of Cap's own windows (gpui accepts file drops) is not a
/// hand-off to another app.
fn over_own_window() -> bool {
    let Some((x, y)) = cursor() else {
        return false;
    };
    // SAFETY: plain queries; a null window has no process.
    unsafe {
        let window = WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y });
        if window.is_null() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        process == std::process::id()
    }
}

fn cursor() -> Option<(i32, i32)> {
    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: writes the point.
    (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
}

fn primary_button_down() -> bool {
    // SAFETY: plain query.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    key_down(if swapped {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RBUTTON
    } else {
        VK_LBUTTON
    })
}

fn key_down(key: u16) -> bool {
    // SAFETY: plain query.
    (unsafe { GetAsyncKeyState(i32::from(key)) } as u16) & 0x8000 != 0
}

#[cfg(test)]
mod drag_pixels {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    fn dib_channels_and_alpha_match_for_odd_sizes() {
        for alpha in [255, 127, 0] {
            let mut image = image::RgbaImage::from_pixel(33, 7, image::Rgba([10, 25, 60, 255]));
            image.get_pixel_mut(32, 6)[3] = alpha;
            let mut out = vec![0; image.as_raw().len()];
            write_drag_pixels(&image, &mut out);
            for (dst, p) in out.as_chunks::<4>().0.iter().zip(image.pixels()) {
                let a = u32::from(p[3]);
                let scaled = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
                assert_eq!(*dst, [scaled(60), scaled(25), scaled(10), p[3]]);
            }
        }
    }

    #[test]
    #[ignore = "release benchmark"]
    fn benchmark_drag_pixels() {
        for alpha in [255, 140] {
            let image = image::RgbaImage::from_pixel(480, 270, image::Rgba([90, 68, 27, alpha]));
            let mut out = vec![0; image.as_raw().len()];
            let mut timings = [std::time::Duration::ZERO; 15];
            for elapsed in &mut timings {
                let start = Instant::now();
                for _ in 0..100 {
                    write_drag_pixels(black_box(&image), black_box(&mut out));
                }
                *elapsed = start.elapsed();
            }
            timings.sort_unstable();
            eprintln!("{:?}", timings[7] / 100);
        }
    }
}
