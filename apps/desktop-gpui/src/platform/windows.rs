use std::ffi::c_void;
use std::path::{Path, PathBuf};

use gpui::{ForegroundExecutor, Window, WindowAppearance};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GWL_EXSTYLE, GetForegroundWindow, GetWindowDisplayAffinity, GetWindowLongPtrW,
    GetWindowRect, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IsIconic, IsWindowVisible, IsZoomed,
    LWA_ALPHA, PostMessageW, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_CLOSE, WM_NCACTIVATE, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

use super::{ForcedAppearance, MaterialKind, PanelBehavior};

mod capture_exclusion;
mod capture_loss;
pub mod file_drag;
mod hidden_frame;
mod session_end;
mod url_prompt;
mod url_scheme;

pub use url_prompt::url_scheme_prompt;

#[derive(Clone, Copy)]
pub struct NativeWindow(isize);

impl NativeWindow {
    fn hwnd(self) -> HWND {
        self.0 as HWND
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.
            && self.height > 0.
    }
}

#[derive(Clone, Copy, Debug)]
struct DisplayGeometry {
    physical: Rect,
    logical: Rect,
}

fn native_handle(window: &Window) -> Option<isize> {
    // Test builds only ever have gpui's test windows, which panic when asked
    // for a platform handle instead of returning an error.
    if cfg!(test) {
        return None;
    }
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get())
}

pub fn window_hwnd(window: &Window) -> Option<isize> {
    native_handle(window)
}

pub fn native_window(window: &Window) -> Option<NativeWindow> {
    native_handle(window).map(NativeWindow)
}

pub fn mouse_capture_losses(
    native: NativeWindow,
) -> std::io::Result<tokio::sync::mpsc::Receiver<()>> {
    capture_loss::install(native.hwnd())
}

pub fn owns_mouse_capture(native: NativeWindow) -> bool {
    capture_loss::owns_capture(native.hwnd())
}

pub fn install_main_window_frame_policy(native: &NativeWindow) -> std::io::Result<()> {
    hidden_frame::install(native.hwnd())
}

pub fn install_session_end_handler(
    native: &NativeWindow,
    on_session_end: fn(),
) -> std::io::Result<()> {
    session_end::install(native.hwnd(), on_session_end)
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(hwnd: HWND, attribute: u32, value: *const c_void, size: u32) -> i32;
}

pub fn apply_window_theme(
    window: &Window,
    appearance: ForcedAppearance,
    executor: &ForegroundExecutor,
) {
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let Some(native) = native_window(window) else {
        return;
    };
    let dark = i32::from(match appearance {
        ForcedAppearance::System => matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        ForcedAppearance::Light => false,
        ForcedAppearance::Dark => true,
    });
    executor
        .spawn(async move {
            let result = unsafe {
                DwmSetWindowAttribute(
                    native.hwnd(),
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    std::ptr::addr_of!(dark).cast(),
                    std::mem::size_of_val(&dark) as u32,
                )
            };
            if result < 0 {
                tracing::debug!(result, "native window theme is not supported");
                return;
            }
            unsafe {
                // As in Tao, redraw the nonclient colors without changing OS focus.
                let active = GetForegroundWindow() == native.hwnd();
                DefWindowProcW(native.hwnd(), WM_NCACTIVATE, usize::from(!active), 0);
                DefWindowProcW(native.hwnd(), WM_NCACTIVATE, usize::from(active), 0);
            }
        })
        .detach();
}

pub fn window_is_dark(_window: &Window) -> Option<bool> {
    None
}

pub fn debug_titlebar_state(_window: &Window) -> Option<String> {
    None
}

pub fn install_window_material(_native: &NativeWindow, _radius: f64) -> Option<MaterialKind> {
    None
}

pub fn recording_controls_level() -> isize {
    1
}

pub fn target_overlay_level() -> isize {
    1
}

pub fn screenshot_picker_level() -> isize {
    target_overlay_level()
}

pub fn recording_area_level() -> isize {
    1
}

pub fn under_picker_level() -> isize {
    1
}

pub fn teleprompter_level() -> isize {
    1
}

pub fn set_window_alpha(_native: &NativeWindow, _alpha: f64) -> f64 {
    1.
}

/// Whether windows can be left out of screen captures here: Windows 10 2004
/// (build 19041) and later, on a desktop that is not remote or streamed
/// (where [`set_window_capture_hidden`] keeps windows visible on purpose).
pub fn capture_exclusion_available() -> bool {
    capture_exclusion::exclusion_build_supported()
        && capture_exclusion::streamed_display_reason().is_none()
}

/// Whether the window is already left out of screen captures.
pub fn window_capture_hidden(native: &NativeWindow) -> bool {
    let mut current = WDA_NONE;
    let read = unsafe { GetWindowDisplayAffinity(native.hwnd(), &mut current) != 0 };
    read && current == WDA_EXCLUDEFROMCAPTURE
}

pub fn set_window_capture_hidden(native: &NativeWindow, hidden: bool) -> usize {
    let streamed = hidden
        .then(capture_exclusion::streamed_display_reason)
        .flatten();
    if let Some(reason) = &streamed {
        tracing::debug!(%reason, "keeping window visible on streamed desktop");
    }
    let affinity = if hidden && streamed.is_none() {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    unsafe {
        if SetWindowDisplayAffinity(native.hwnd(), affinity) == 0 {
            return 0;
        }
        let mut current = WDA_NONE;
        if GetWindowDisplayAffinity(native.hwnd(), &mut current) == 0 {
            return affinity as usize;
        }
        current as usize
    }
}

/// Let the mouse fall through to whatever is under the window. Windows hit
/// tests past a window only when it is both layered and transparent; full
/// opacity keeps a layered window drawn exactly as before. Restyling sends
/// the window messages, so call it with no gpui borrow held.
pub fn set_window_click_through(native: &NativeWindow, click_through: bool) -> bool {
    let hwnd = native.hwnd();
    let bits = (WS_EX_LAYERED | WS_EX_TRANSPARENT) as isize;
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let wanted = if click_through {
            style | bits
        } else {
            style & !bits
        };
        if wanted != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
            if click_through {
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            }
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        (style & bits == bits) == click_through
    }
}

/// Windows shows and closes these popups without a system fade already.
pub fn set_window_unanimated(_native: &NativeWindow) {}

pub fn set_draw_cursor() {}

pub fn reset_cursor() {}

pub fn restore_borderless_style(_native: &NativeWindow) {}

pub fn remove_popup_window_chrome(_native: &NativeWindow) {}

fn to_rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn display_geometries() -> Vec<DisplayGeometry> {
    scap_targets::Display::list()
        .into_iter()
        .filter_map(|display| {
            let physical = display.raw_handle().physical_bounds()?;
            let logical = display.raw_handle().logical_bounds()?;
            let geometry = DisplayGeometry {
                physical: to_rect(
                    physical.position().x(),
                    physical.position().y(),
                    physical.size().width(),
                    physical.size().height(),
                ),
                logical: to_rect(
                    logical.position().x(),
                    logical.position().y(),
                    logical.size().width(),
                    logical.size().height(),
                ),
            };
            (geometry.physical.is_valid() && geometry.logical.is_valid()).then_some(geometry)
        })
        .collect()
}

fn intersection_area(first: Rect, second: Rect) -> f64 {
    if !first.is_valid() || !second.is_valid() {
        return 0.;
    }
    let width = (first.x + first.width).min(second.x + second.width) - first.x.max(second.x);
    let height = (first.y + first.height).min(second.y + second.height) - first.y.max(second.y);
    if width > 0. && height > 0. {
        width * height
    } else {
        0.
    }
}

fn center_distance_squared(first: Rect, second: Rect) -> f64 {
    let dx = first.x + first.width / 2. - (second.x + second.width / 2.);
    let dy = first.y + first.height / 2. - (second.y + second.height / 2.);
    dx.mul_add(dx, dy * dy)
}

fn select_physical_display(rect: Rect, displays: &[DisplayGeometry]) -> Option<DisplayGeometry> {
    displays
        .iter()
        .max_by(|first, second| {
            intersection_area(rect, first.physical)
                .total_cmp(&intersection_area(rect, second.physical))
                .then_with(|| {
                    center_distance_squared(rect, second.physical)
                        .total_cmp(&center_distance_squared(rect, first.physical))
                })
        })
        .copied()
}

fn select_logical_display(
    rect: Rect,
    displays: &[DisplayGeometry],
    exact: bool,
) -> Option<DisplayGeometry> {
    if exact
        && let Some(display) = displays.iter().find(|display| {
            let bounds = display.logical;
            (rect.x - bounds.x).abs() <= 1.
                && (rect.y - bounds.y).abs() <= 1.
                && (rect.width - bounds.width).abs() <= 1.
                && (rect.height - bounds.height).abs() <= 1.
        })
    {
        return Some(*display);
    }
    displays
        .iter()
        .max_by(|first, second| {
            intersection_area(rect, first.logical)
                .total_cmp(&intersection_area(rect, second.logical))
                .then_with(|| {
                    center_distance_squared(rect, second.logical)
                        .total_cmp(&center_distance_squared(rect, first.logical))
                })
        })
        .copied()
}

fn physical_to_logical(rect: Rect, display: DisplayGeometry) -> Rect {
    let scale_x = display.logical.width / display.physical.width;
    let scale_y = display.logical.height / display.physical.height;
    Rect {
        x: display.logical.x + (rect.x - display.physical.x) * scale_x,
        y: display.logical.y + (rect.y - display.physical.y) * scale_y,
        width: rect.width * scale_x,
        height: rect.height * scale_y,
    }
}

fn logical_to_physical(rect: Rect, display: DisplayGeometry) -> Rect {
    let scale_x = display.physical.width / display.logical.width;
    let scale_y = display.physical.height / display.logical.height;
    Rect {
        x: display.physical.x + (rect.x - display.logical.x) * scale_x,
        y: display.physical.y + (rect.y - display.logical.y) * scale_y,
        width: rect.width * scale_x,
        height: rect.height * scale_y,
    }
}

fn window_physical_frame(native: &NativeWindow) -> Option<Rect> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        (GetWindowRect(native.hwnd(), &mut rect) != 0).then(|| {
            to_rect(
                rect.left as f64,
                rect.top as f64,
                (rect.right - rect.left) as f64,
                (rect.bottom - rect.top) as f64,
            )
        })
    }
}

fn apply_physical_frame(hwnd: HWND, insert_after: HWND, rect: Rect, flags: u32) {
    if !rect.is_valid() {
        return;
    }
    let x = rect.x.round() as i32;
    let y = rect.y.round() as i32;
    let width = rect.width.round() as i32;
    let height = rect.height.round() as i32;
    unsafe {
        SetWindowPos(hwnd, insert_after, x, y, width, height, flags);
        let mut actual = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut actual) != 0
            && (actual.left != x
                || actual.top != y
                || actual.right - actual.left != width
                || actual.bottom - actual.top != height)
        {
            SetWindowPos(hwnd, insert_after, x, y, width, height, flags);
        }
    }
}

fn set_physical_frame(native: &NativeWindow, rect: Rect) {
    apply_physical_frame(native.hwnd(), HWND_TOP, rect, SWP_NOACTIVATE | SWP_NOZORDER);
}

pub fn window_frame(native: &NativeWindow) -> (f64, f64, f64, f64) {
    window_physical_frame(native)
        .map(|rect| (rect.x, rect.y, rect.width, rect.height))
        .unwrap_or_default()
}

pub fn set_window_frame(native: &NativeWindow, x: f64, y: f64, width: f64, height: f64) {
    set_physical_frame(native, to_rect(x, y, width, height));
}

pub fn window_logical_frame(native: &NativeWindow) -> (f64, f64, f64, f64) {
    let Some(physical) = window_physical_frame(native) else {
        return (0., 0., 0., 0.);
    };
    let displays = display_geometries();
    let logical = select_physical_display(physical, &displays)
        .map(|display| physical_to_logical(physical, display))
        .unwrap_or(physical);
    (logical.x, logical.y, logical.width, logical.height)
}

pub fn set_window_logical_frame(native: &NativeWindow, x: f64, y: f64, width: f64, height: f64) {
    let logical = to_rect(x, y, width, height);
    if !logical.is_valid() {
        return;
    }
    let displays = display_geometries();
    let physical = select_logical_display(logical, &displays, false)
        .map(|display| logical_to_physical(logical, display))
        .unwrap_or(logical);
    set_physical_frame(native, physical);
}

pub fn set_panel_clear(_native: &NativeWindow, _clear: bool) {}

pub fn place_overlay_panel(
    native: &NativeWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    _level: isize,
) {
    let logical = to_rect(x, y, width, height);
    if !logical.is_valid() {
        return;
    }
    let displays = display_geometries();
    let physical = select_logical_display(logical, &displays, true)
        .map(|display| logical_to_physical(logical, display))
        .unwrap_or(logical);
    apply_physical_frame(
        native.hwnd(),
        HWND_TOPMOST,
        physical,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

pub fn apply_panel_behavior(window: &Window, behavior: PanelBehavior) {
    let _ = (behavior.join_all_spaces, behavior.shadow);
    let Some(native) = native_window(window) else {
        return;
    };
    let insert_after = if behavior.level > 0 {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    unsafe {
        SetWindowPos(
            native.hwnd(),
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

pub fn kick_display_link(_window: &Window) {}

pub fn take_key_only_on_click(_window: &Window) {}

pub fn take_key_only_when_active(_window: &Window) {}

pub fn hide_native(native: &NativeWindow) {
    unsafe {
        ShowWindowAsync(native.hwnd(), SW_HIDE);
    }
}

pub fn show_native(native: &NativeWindow) {
    unsafe {
        let command = if IsIconic(native.hwnd()) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        ShowWindowAsync(native.hwnd(), command);
    }
}

pub fn show_native_on_active_space(native: &NativeWindow) {
    show_native(native);
}

/// [`show_native`] without activating the window: it is shown (restored if
/// minimized) and put on top, and the app in use keeps the foreground.
pub fn show_native_quietly(native: &NativeWindow) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    unsafe {
        ShowWindowAsync(native.hwnd(), SW_SHOWNOACTIVATE);
        // Windows keeps another app's foreground window above a plain HWND_TOP
        // from a background app; through the topmost band and straight back
        // lands it on top of the ordinary windows, still not activated.
        SetWindowPos(native.hwnd(), HWND_TOPMOST, 0, 0, 0, 0, flags);
        SetWindowPos(native.hwnd(), HWND_NOTOPMOST, 0, 0, 0, 0, flags);
    }
}

pub fn order_front_native(native: &NativeWindow) {
    unsafe {
        SetWindowPos(
            native.hwnd(),
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

pub fn set_panel_level(_native: &NativeWindow, _level: isize) {}

/// Synchronous on purpose: `order_front_native`'s posted `HWND_TOP` lands
/// after an overlay's own activation and loses to it.
pub fn raise_panel_native(native: &NativeWindow, _level: isize) {
    unsafe {
        SetWindowPos(
            native.hwnd(),
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn overlap_is_visible(first: Rect, second: Rect) -> bool {
    const MIN_VISIBLE: f64 = 80.;
    if !first.is_valid() || !second.is_valid() {
        return false;
    }
    let overlap_width =
        (first.x + first.width).min(second.x + second.width) - first.x.max(second.x);
    let overlap_height =
        (first.y + first.height).min(second.y + second.height) - first.y.max(second.y);
    overlap_width >= MIN_VISIBLE.min(first.width) && overlap_height >= MIN_VISIBLE.min(first.height)
}

pub fn frame_is_on_screen(x: f64, y: f64, width: f64, height: f64) -> bool {
    let frame = to_rect(x, y, width, height);
    if !frame.is_valid() {
        return false;
    }
    let displays = display_geometries();
    if displays.is_empty() {
        return true;
    }
    displays
        .iter()
        .any(|display| overlap_is_visible(frame, display.physical))
}

pub fn close_native(native: &NativeWindow) {
    unsafe {
        PostMessageW(native.hwnd(), WM_CLOSE, 0, 0);
    }
}

pub fn minimize_native(native: &NativeWindow) {
    unsafe {
        ShowWindowAsync(native.hwnd(), SW_MINIMIZE);
    }
}

pub fn zoom_native(native: &NativeWindow) {
    unsafe {
        let command = if IsZoomed(native.hwnd()) != 0 {
            SW_RESTORE
        } else {
            SW_MAXIMIZE
        };
        ShowWindowAsync(native.hwnd(), command);
    }
}

pub fn maximize_if_larger_than_work_area(window: &Window, cx: &gpui::App) {
    let Some(native) = native_window(window) else {
        return;
    };
    let Some(display) = window.display(cx) else {
        return;
    };
    let (_, _, width, height) = window_logical_frame(&native);
    let work = display.visible_bounds().size;
    if width > f64::from(f32::from(work.width)) || height > f64::from(f32::from(work.height)) {
        unsafe {
            ShowWindowAsync(native.hwnd(), SW_MAXIMIZE);
        }
    }
}

pub fn window_is_visible(window: &Window) -> bool {
    native_handle(window).is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd as HWND) != 0 })
}

pub fn window_is_minimized(window: &Window) -> bool {
    native_handle(window).is_some_and(|hwnd| unsafe { IsIconic(hwnd as HWND) != 0 })
}

pub fn show_window_without_focus(window: &Window) {
    let Some(native) = native_window(window) else {
        return;
    };
    unsafe {
        ShowWindowAsync(native.hwnd(), SW_SHOWNOACTIVATE);
        SetWindowPos(
            native.hwnd(),
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
        );
    }
}

pub fn window_number(window: &Window) -> Option<isize> {
    native_handle(window)
}

pub fn open_image_panel(extensions: &[&str]) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if !extensions.is_empty() {
        dialog = dialog.add_filter(crate::i18n::tr::dialog::file::images_filter(), extensions);
    }
    dialog.pick_file()
}

pub fn open_audio_panel() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(
            crate::i18n::tr::dialog::file::audio_filter(),
            &["mp3", "wav", "m4a", "ogg", "flac", "aac"],
        )
        .pick_file()
}

pub fn confirm_dialog(
    title: &str,
    message: &str,
    accept: &str,
    cancel: &str,
    warning: bool,
) -> bool {
    let level = if warning {
        rfd::MessageLevel::Warning
    } else {
        rfd::MessageLevel::Info
    };
    let result = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(message)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            accept.to_string(),
            cancel.to_string(),
        ))
        .set_level(level)
        .show();
    super::confirmation_accepted(result, accept)
}

pub fn alert_dialog(title: &str, message: &str) {
    let _ = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .set_level(rfd::MessageLevel::Info)
        .show();
}

pub fn activate_app() {}

pub fn focus_capture_target_window(id: &scap_targets::WindowId) -> bool {
    let Some(window) = scap_targets::Window::from_id(id) else {
        return false;
    };
    let hwnd = window.raw_handle().inner().0 as HWND;
    if hwnd.is_null() {
        return false;
    }
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd) != 0
    }
}

pub fn install_url_scheme_handler() {
    url_scheme::install();
}

pub fn save_file_panel(suggested: &str, extensions: &[&str]) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_file_name(suggested);
    if !extensions.is_empty() {
        dialog = dialog.add_filter(crate::i18n::tr::dialog::file::export_filter(), extensions);
    }
    dialog.save_file()
}

pub fn copy_file_to_clipboard(path: &Path, _cx: &gpui::App) -> Result<(), String> {
    use clipboard_rs::{Clipboard, ClipboardContext};

    let path = super::clipboard_file_path(path)?;
    let path = path
        .to_str()
        .ok_or("The clipboard file path is not valid Unicode")?;
    ClipboardContext::new()
        .map_err(crate::i18n::tr::dialog::clipboard::unavailable_error)?
        .set_files(vec![path.to_owned()])
        .map_err(crate::i18n::tr::dialog::clipboard::copy_file)
}

pub struct ClipboardImage(clipboard_rs::RustImageData);

pub fn prepare_clipboard_image(bytes: Vec<u8>) -> Result<ClipboardImage, String> {
    use clipboard_rs::RustImageData;
    use clipboard_rs::common::RustImage;

    RustImageData::from_bytes(&bytes)
        .map(ClipboardImage)
        .map_err(|error| format!("Could not load the clipboard image: {error}"))
}

pub fn write_clipboard_image(image: ClipboardImage, _cx: &gpui::App) -> Result<(), String> {
    use clipboard_rs::{Clipboard, ClipboardContext};

    ClipboardContext::new()
        .map_err(crate::i18n::tr::dialog::clipboard::unavailable_error)?
        .set_image(image.0)
        .map_err(crate::i18n::tr::dialog::clipboard::copy_image)
}

pub fn desktop_picture_path() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SystemParametersInfoW,
    };

    let mut buffer = vec![0u16; 32_768];
    let success = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            buffer.as_mut_ptr().cast(),
            0,
        )
    };
    if success == 0 {
        tracing::warn!(error = %std::io::Error::last_os_error(), "failed to read desktop wallpaper path");
        return None;
    }
    let length = buffer.iter().position(|character| *character == 0)?;
    (length > 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..length])))
}

pub fn set_activation_policy(_regular: bool) -> bool {
    false
}

pub fn activation_policy() -> isize {
    -1
}

pub fn show_about_panel(_name: &str, _version: &str) {}

pub fn escape_hotkey_events() -> flume::Receiver<()> {
    flume::unbounded().1
}

pub fn register_escape_hotkey() {}

pub fn unregister_escape_hotkey() {}

pub fn return_hotkey_events() -> flume::Receiver<()> {
    flume::unbounded().1
}

pub fn register_return_hotkey() {}

pub fn unregister_return_hotkey() {}

#[cfg(test)]
mod tests {
    use super::{Rect, logical_to_physical, overlap_is_visible, physical_to_logical, to_rect};

    fn display(physical: Rect, logical: Rect) -> super::DisplayGeometry {
        super::DisplayGeometry { physical, logical }
    }

    #[test]
    fn converts_negative_mixed_dpi_monitor_coordinates() {
        let display = display(
            to_rect(-2560., -120., 2560., 1440.),
            to_rect(-1706.6666667, -80., 1706.6666667, 960.),
        );
        let logical = physical_to_logical(to_rect(-1280., 600., 1280., 720.), display);
        assert!((logical.x + 853.3333333).abs() < 0.01);
        assert!((logical.y - 400.).abs() < 0.01);
        assert!((logical.width - 853.3333333).abs() < 0.01);
        assert!((logical.height - 480.).abs() < 0.01);
        let physical = logical_to_physical(logical, display);
        assert!((physical.x + 1280.).abs() < 0.01);
        assert!((physical.y - 600.).abs() < 0.01);
        assert!((physical.width - 1280.).abs() < 0.01);
        assert!((physical.height - 720.).abs() < 0.01);
    }

    #[test]
    fn visible_frame_requires_grabbable_overlap() {
        let monitor = to_rect(-1920., 0., 1920., 1080.);
        assert!(overlap_is_visible(
            to_rect(-1910., 20., 100., 100.),
            monitor
        ));
        assert!(!overlap_is_visible(to_rect(-1990., 20., 70., 70.), monitor));
        assert!(!overlap_is_visible(
            to_rect(-1900., 1070., 500., 100.),
            monitor
        ));
        assert!(overlap_is_visible(
            to_rect(-1900., 1070., 500., 10.),
            monitor
        ));
        assert!(!overlap_is_visible(to_rect(0., 0., 0., 100.), monitor));
    }
}

pub fn begin_file_drag(window: &Window, path: &std::path::Path) -> bool {
    native_handle(window)
        .is_some_and(|hwnd| file_drag::begin(hwnd, path, None, false, |_| {}))
}

pub fn system_settings_frame() -> Option<(f64, f64, f64, f64)> {
    None
}

/// macOS raises an app-control prompt; Windows has no such prompt.
pub fn app_control_prompt_visible() -> bool {
    false
}

pub fn system_settings_frontmost() -> bool {
    false
}

pub fn window_is_closable(_window: &Window) -> bool {
    false
}
