use image::{
    ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{
    collections::HashMap,
    ffi::OsString,
    mem,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    str::FromStr,
};
use tracing::error;
use windows::{
    Graphics::Capture::GraphicsCaptureItem,
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY,
            DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
            QueryDisplayConfig,
        },
        Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, TRUE, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DEVMODEW, DIB_RGB_COLORS, DISPLAY_DEVICE_STATE_FLAGS, DISPLAY_DEVICEW, DeleteDC,
                ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplayMonitors,
                EnumDisplaySettingsW, GdiFlush, GetMonitorInfoW, GetObjectW, HBITMAP, HDC,
                HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFOEXW,
                MonitorFromPoint, MonitorFromWindow, SelectObject,
            },
        },
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            Threading::{
                GetCurrentProcessId, OpenProcess, PROCESS_NAME_FORMAT,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
            WinRT::Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::{
            HiDpi::{
                GetDpiForMonitor, GetDpiForWindow, GetProcessDpiAwareness, MDT_EFFECTIVE_DPI,
                PROCESS_PER_MONITOR_DPI_AWARE,
            },
            Shell::ExtractIconExW,
            WindowsAndMessaging::{
                DI_MASK, DI_NORMAL, DrawIconEx, EnumWindows, GCLP_HICON, GCLP_HICONSM, GW_HWNDNEXT,
                GWL_EXSTYLE, GWL_STYLE, GetClassLongPtrW, GetClassNameW, GetClientRect,
                GetCursorPos, GetIconInfo, GetLayeredWindowAttributes, GetWindow,
                GetWindowLongPtrW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
                GetWindowTextW, GetWindowThreadProcessId, HICON, ICON_BIG, ICON_SMALL, ICONINFO,
                IsIconic, IsWindow, IsWindowVisible, SMTO_ABORTIFHUNG, SMTO_BLOCK,
                SendMessageTimeoutW, WM_GETICON, WS_CHILD, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_EX_TRANSPARENT, WindowFromPoint,
            },
        },
    },
    core::{BOOL, Owned, PCWSTR, PWSTR, w},
};

use crate::bounds::{
    LogicalBounds, LogicalPosition, LogicalSize, PhysicalBounds, PhysicalPosition, PhysicalSize,
};

// All of this assumes PROCESS_PER_MONITOR_DPI_AWARE
//
// On Windows it's nigh impossible to get the logical position of a display
// or window, since there's no simple API that accounts for each monitor having different DPI.

static IGNORED_EXES: &[&str] = &[
    // As it's a system webview it isn't owned by the Cap process.
    "webview2",
    "msedgewebview2",
    // Just make sure, lol
    "cap",
];

#[derive(Clone, Copy)]
pub struct DisplayImpl(HMONITOR);

unsafe impl Send for DisplayImpl {}

impl DisplayImpl {
    pub fn primary() -> Self {
        // Find the primary monitor by checking the MONITORINFOF_PRIMARY flag
        const MONITORINFOF_PRIMARY: u32 = 1u32;

        for display in Self::list() {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;

            unsafe {
                if GetMonitorInfoW(display.0, &mut info as *mut _ as *mut _).as_bool()
                    && (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0
                {
                    return display;
                }
            }
        }

        // Fallback to the old method if no primary monitor is found
        let point = POINT { x: 0, y: 0 };
        let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
        Self(monitor)
    }

    pub fn list() -> Vec<Self> {
        unsafe extern "system" fn monitor_enum_proc(
            hmonitor: HMONITOR,
            _hdc: HDC,
            _lprc_clip: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let list = unsafe { &mut *(lparam.0 as *mut Vec<DisplayImpl>) };
            list.push(DisplayImpl(hmonitor));
            TRUE
        }

        let mut list = vec![];
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(monitor_enum_proc),
                LPARAM(std::ptr::addr_of_mut!(list) as isize),
            );
        }

        list
    }

    pub fn inner(&self) -> HMONITOR {
        self.0
    }

    pub fn raw_id(&self) -> DisplayIdImpl {
        DisplayIdImpl(self.0.0 as u64)
    }

    pub fn is_internal_panel(&self) -> bool {
        let mut monitor = MONITORINFOEXW::default();
        monitor.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;
        if !unsafe { GetMonitorInfoW(self.0, (&raw mut monitor).cast()) }.as_bool() {
            return false;
        }
        let (mut path_count, mut mode_count) = (0, 0);
        let flags = QDC_ONLY_ACTIVE_PATHS;
        if unsafe { GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) }.is_err()
            || path_count == 0
            || mode_count == 0
        {
            return false;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if unsafe {
            QueryDisplayConfig(
                flags,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        }
        .is_err()
        {
            return false;
        }
        let targets = paths.iter().take(path_count as usize).filter_map(|path| {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            (unsafe { DisplayConfigGetDeviceInfo((&raw mut source).cast()) } == 0)
                .then_some((source.viewGdiDeviceName, path.targetInfo.outputTechnology))
        });
        internal_panel_for_device(&monitor.szDevice, targets)
    }

    pub fn from_id(id: String) -> Option<Self> {
        let parsed_id = id.parse::<u64>().ok()?;
        Self::list().into_iter().find(|d| d.raw_id().0 == parsed_id)
    }

    pub fn logical_size(&self) -> Option<LogicalSize> {
        let physical_size = self.physical_size()?;

        let dpi = unsafe {
            let mut dpi_x = 0;
            GetDpiForMonitor(self.0, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut 0).ok()?;
            dpi_x
        };

        let scale = dpi as f64 / 96.0;

        Some(LogicalSize::new(
            physical_size.width() / scale,
            physical_size.height() / scale,
        ))
    }

    pub fn logical_bounds(&self) -> Option<LogicalBounds> {
        let physical_bounds = self.physical_bounds()?;

        let dpi = unsafe {
            let mut dpi_x = 0;
            GetDpiForMonitor(self.0, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut 0).ok()?;
            dpi_x
        };

        let scale = dpi as f64 / 96.0;

        Some(LogicalBounds::new(
            LogicalPosition::new(
                physical_bounds.position().x() / scale,
                physical_bounds.position().y() / scale,
            ),
            LogicalSize::new(
                physical_bounds.size().width() / scale,
                physical_bounds.size().height() / scale,
            ),
        ))
    }

    pub fn get_containing_cursor() -> Option<Self> {
        let cursor = get_cursor_position()?;
        let point = POINT {
            x: cursor.x() as i32,
            y: cursor.y() as i32,
        };

        let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
        if monitor.0 as usize != 0 {
            Some(Self(monitor))
        } else {
            None
        }
    }

    pub fn physical_bounds(&self) -> Option<PhysicalBounds> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;

        unsafe { GetMonitorInfoW(self.0, &mut info as *mut _ as *mut _) }
            .as_bool()
            .then(|| {
                let rect = info.monitorInfo.rcMonitor;
                PhysicalBounds::new(
                    PhysicalPosition::new(rect.left as f64, rect.top as f64),
                    PhysicalSize::new(
                        rect.right as f64 - rect.left as f64,
                        rect.bottom as f64 - rect.top as f64,
                    ),
                )
            })
    }

    pub fn physical_position(&self) -> Option<PhysicalPosition> {
        Some(self.physical_bounds()?.position())
    }

    pub fn physical_size(&self) -> Option<PhysicalSize> {
        Some(self.physical_bounds()?.size())
    }

    pub fn refresh_rate(&self) -> f64 {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;

        unsafe {
            if GetMonitorInfoW(self.0, &mut info as *mut _ as *mut _).as_bool() {
                let device_name = info.szDevice;
                let mut devmode = DEVMODEW {
                    dmSize: mem::size_of::<DEVMODEW>() as u16,
                    ..Default::default()
                };

                if EnumDisplaySettingsW(
                    PCWSTR(device_name.as_ptr()),
                    ENUM_CURRENT_SETTINGS,
                    &mut devmode,
                )
                .as_bool()
                {
                    devmode.dmDisplayFrequency as f64
                } else {
                    0.0
                }
            } else {
                0.0
            }
        }
    }

    pub fn name(&self) -> Option<String> {
        unsafe {
            let mut monitor_info = MONITORINFOEXW {
                monitorInfo: windows::Win32::Graphics::Gdi::MONITORINFO {
                    cbSize: mem::size_of::<MONITORINFOEXW>() as u32,
                    rcMonitor: RECT::default(),
                    rcWork: RECT::default(),
                    dwFlags: 0,
                },
                szDevice: [0; 32],
            };

            if GetMonitorInfoW(self.0, &mut monitor_info as *mut _ as *mut _).as_bool() {
                let device_name = PCWSTR::from_raw(monitor_info.szDevice.as_ptr());

                let mut display_device = DISPLAY_DEVICEW {
                    cb: mem::size_of::<DISPLAY_DEVICEW>() as u32,
                    DeviceName: [0; 32],
                    DeviceString: [0; 128],
                    StateFlags: DISPLAY_DEVICE_STATE_FLAGS(0),
                    DeviceID: [0; 128],
                    DeviceKey: [0; 128],
                };

                if EnumDisplayDevicesW(device_name, 0, &mut display_device, 0).as_bool() {
                    let device_string = display_device.DeviceString;
                    let len = device_string
                        .iter()
                        .position(|&x| x == 0)
                        .unwrap_or(device_string.len());

                    return Some(String::from_utf16_lossy(&device_string[..len]));
                }
            }
        }

        None
    }

    pub fn try_as_capture_item(&self) -> windows::core::Result<GraphicsCaptureItem> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        unsafe { interop.CreateForMonitor(self.0) }
    }
}

fn internal_panel_for_device(
    device: &[u16; 32],
    targets: impl IntoIterator<Item = ([u16; 32], DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY)>,
) -> bool {
    fn name(buffer: &[u16]) -> &[u16] {
        buffer.split(|&c| c == 0).next().unwrap_or_default()
    }
    let device = name(device);
    if device.is_empty() {
        return false;
    }
    let mut internal = false;
    for (source, technology) in targets {
        if name(&source) != device {
            continue;
        }
        if !matches!(
            technology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        ) {
            return false;
        }
        internal = true;
    }
    internal
}

fn get_cursor_position() -> Option<PhysicalPosition> {
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut point).is_ok() {
            Some(PhysicalPosition {
                x: point.x as f64,
                y: point.y as f64,
            })
        } else {
            None
        }
    }
}

#[derive(Default)]
pub struct WindowListCache {
    process_paths: HashMap<u32, Option<PathBuf>>,
    file_descriptions: HashMap<PathBuf, Option<String>>,
    executable_icons: HashMap<PathBuf, Option<Vec<u8>>>,
    window_icons: HashMap<isize, Option<Vec<u8>>>,
}

impl WindowListCache {
    pub fn list(&mut self) -> Vec<crate::Window> {
        self.process_paths.clear();
        self.file_descriptions.clear();
        self.executable_icons.clear();
        self.window_icons.clear();
        WindowImpl::list_with_cache(self)
            .into_iter()
            .map(crate::Window)
            .collect()
    }

    pub fn is_valid(&mut self, window: &crate::Window) -> bool {
        window.raw_handle().is_valid_with_cache(self)
    }

    pub fn is_on_screen(&mut self, window: &crate::Window) -> bool {
        window.raw_handle().is_on_screen_with_cache(self)
    }

    pub fn owner_name(&mut self, window: &crate::Window) -> Option<String> {
        self.window_owner_name(window.raw_handle())
    }

    pub fn app_icon(&mut self, window: &crate::Window) -> Option<Vec<u8>> {
        self.app_icon_with_timeout(window).0
    }

    pub fn app_icon_with_timeout(&mut self, window: &crate::Window) -> (Option<Vec<u8>>, bool) {
        window.raw_handle().app_icon_with_cache(self)
    }

    pub fn retry_icon(&mut self, window: &crate::Window) -> Option<Vec<u8>> {
        let handle = window.raw_handle();
        let icon = match handle.request_icon(ICON_SMALL, 100) {
            WindowIconReply::Icon(icon) => icon,
            WindowIconReply::Empty => match handle.request_icon(ICON_BIG, 50) {
                WindowIconReply::Icon(icon) => icon,
                _ => return None,
            },
            WindowIconReply::TimedOut => return None,
        };
        let bytes = hicon_to_png_bytes(icon)?;
        self.window_icons
            .insert(handle.0.0 as isize, Some(bytes.clone()));
        Some(bytes)
    }

    fn process_path(&mut self, pid: u32) -> Option<&Path> {
        self.process_paths
            .entry(pid)
            .or_insert_with(|| unsafe { pid_to_exe_path(pid) }.ok())
            .as_deref()
    }

    fn window_owner_name(&mut self, window: &WindowImpl) -> Option<String> {
        let path = self.process_path(window.process_id())?.to_owned();
        self.file_descriptions
            .entry(path)
            .or_insert_with_key(|path| {
                WindowImpl::get_file_description(path).or_else(|| {
                    path.file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                })
            })
            .clone()
    }
}

#[derive(Clone, Copy)]
pub struct WindowImpl(HWND);

impl WindowImpl {
    pub fn list() -> Vec<Self> {
        Self::list_with_cache(&mut WindowListCache::default())
    }

    fn list_with_cache(cache: &mut WindowListCache) -> Vec<Self> {
        struct EnumContext<'a> {
            list: Vec<WindowImpl>,
            current_process_id: u32,
            cache: &'a mut WindowListCache,
        }

        unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let context = unsafe { &mut *(lparam.0 as *mut EnumContext) };

            if is_window_valid_for_enumeration(hwnd, context.current_process_id, context.cache) {
                context.list.push(WindowImpl(hwnd));
            }

            TRUE
        }

        let mut context = EnumContext {
            list: vec![],
            current_process_id: unsafe { GetCurrentProcessId() },
            cache,
        };

        unsafe {
            if let Err(error) = EnumWindows(
                Some(enum_windows_proc),
                LPARAM(std::ptr::addr_of_mut!(context) as isize),
            ) {
                error!(%error, "Failed to enumerate top-level windows");
            }
        }

        context.list
    }

    /// Resolve an id straight back to its HWND, without going through
    /// `list()`. Enumeration deliberately skips minimized and cloaked
    /// windows, so a window the user picked and then minimized is absent
    /// from `list()` while still being a perfectly capturable target.
    /// `IsWindow` is the only liveness question that matters here.
    pub fn from_id_direct(id: &WindowIdImpl) -> Option<Self> {
        let hwnd = HWND(id.0 as *mut std::ffi::c_void);
        unsafe { IsWindow(Some(hwnd)) }
            .as_bool()
            .then_some(Self(hwnd))
    }

    pub fn inner(&self) -> HWND {
        self.0
    }

    pub fn get_topmost_at_cursor() -> Option<Self> {
        let cursor = get_cursor_position()?;
        let point = POINT {
            x: cursor.x() as i32,
            y: cursor.y() as i32,
        };

        unsafe {
            // Use WindowFromPoint first as a quick check
            let hwnd_at_point = WindowFromPoint(point);
            if hwnd_at_point != HWND(std::ptr::null_mut()) {
                let current_process_id = GetCurrentProcessId();

                // Walk up the Z-order chain to find the topmost valid window
                let mut current_hwnd = hwnd_at_point;

                loop {
                    // Check if this window is valid for our purposes
                    if is_window_valid_for_topmost_selection(
                        current_hwnd,
                        current_process_id,
                        point,
                    ) {
                        return Some(Self(current_hwnd));
                    }

                    // Move to the next window in Z-order (towards background)
                    current_hwnd =
                        GetWindow(current_hwnd, GW_HWNDNEXT).unwrap_or(HWND(std::ptr::null_mut()));
                    if current_hwnd == HWND(std::ptr::null_mut()) {
                        break;
                    }

                    // Check if this window still contains the point
                    if !is_point_in_window(current_hwnd, point) {
                        continue;
                    }
                }
            }

            // Fallback to enumeration if WindowFromPoint fails
            Self::get_topmost_at_cursor_fallback(point)
        }
    }

    fn get_topmost_at_cursor_fallback(point: POINT) -> Option<Self> {
        struct HitTestData {
            pt: POINT,
            candidates: Vec<HWND>,
            current_process_id: u32,
        }

        unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let data = unsafe { &mut *(lparam.0 as *mut HitTestData) };

            if is_window_valid_for_topmost_selection(hwnd, data.current_process_id, data.pt) {
                data.candidates.push(hwnd);
            }

            TRUE
        }

        let mut data = HitTestData {
            pt: point,
            candidates: Vec::new(),
            current_process_id: unsafe { GetCurrentProcessId() },
        };

        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_proc),
                LPARAM(std::ptr::addr_of_mut!(data) as isize),
            );

            // Sort candidates by Z-order (topmost first)
            data.candidates.sort_by(|&a, &b| {
                // Use GetWindowLong to check topmost status
                let a_topmost = (GetWindowLongW(a, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as i32) != 0;
                let b_topmost = (GetWindowLongW(b, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as i32) != 0;

                match (a_topmost, b_topmost) {
                    (true, false) => std::cmp::Ordering::Less, // a is more topmost
                    (false, true) => std::cmp::Ordering::Greater, // b is more topmost
                    _ => std::cmp::Ordering::Equal,            // Same topmost level
                }
            });

            data.candidates.first().map(|&hwnd| Self(hwnd))
        }
    }

    pub fn list_containing_cursor() -> Vec<Self> {
        let Some(cursor) = get_cursor_position() else {
            return vec![];
        };

        Self::list()
            .into_iter()
            .filter_map(|window| {
                let bounds = window.physical_bounds()?;
                bounds.contains_point(cursor).then_some(window)
            })
            .collect()
    }

    pub fn id(&self) -> WindowIdImpl {
        WindowIdImpl(self.0.0 as u64)
    }

    pub fn level(&self) -> Option<i32> {
        unsafe {
            // Windows doesn't have the same level concept as macOS, but we can approximate
            // using extended window styles and z-order information
            let ex_style = GetWindowLongW(self.0, GWL_EXSTYLE);

            // Check if window has topmost style
            if (ex_style & WS_EX_TOPMOST.0 as i32) != 0 {
                Some(3) // Higher level for topmost windows
            } else {
                Some(0) // Normal level for regular windows
            }
        }
    }

    pub fn owner_name(&self) -> Option<String> {
        WindowListCache::default().window_owner_name(self)
    }

    fn process_id(&self) -> u32 {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(self.0, Some(&mut pid)) };
        pid
    }

    fn get_file_description(file_path: &Path) -> Option<String> {
        unsafe {
            let wide_path: Vec<u16> = file_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let size = GetFileVersionInfoSizeW(PCWSTR(wide_path.as_ptr()), None);
            if size == 0 {
                return None;
            }

            let mut buffer = vec![0u8; size as usize];
            if GetFileVersionInfoW(
                PCWSTR(wide_path.as_ptr()),
                Some(0),
                size,
                buffer.as_mut_ptr() as *mut _,
            )
            .is_err()
            {
                return None;
            }

            let mut len = 0u32;
            let mut value_ptr: *mut u16 = std::ptr::null_mut();

            if VerQueryValueW(
                buffer.as_ptr() as *const _,
                w!("\\StringFileInfo\\040904B0\\FileDescription"),
                &mut value_ptr as *mut _ as *mut *mut _,
                &mut len,
            )
            .as_bool()
                && !value_ptr.is_null()
                && len > 0
            {
                let slice = std::slice::from_raw_parts(value_ptr, len as usize - 1);
                Some(String::from_utf16_lossy(slice))
            } else {
                None
            }
        }
    }

    pub fn app_icon(&self) -> Option<Vec<u8>> {
        unsafe { pid_to_exe_path(self.process_id()) }
            .ok()
            .as_deref()
            .and_then(extract_executable_icons_high_res)
            .or_else(|| self.window_icon().0)
    }

    fn app_icon_with_cache(&self, cache: &mut WindowListCache) -> (Option<Vec<u8>>, bool) {
        let hwnd = self.0.0 as isize;
        if let Some(icon) = cache.window_icons.get(&hwnd) {
            return (icon.clone(), false);
        }

        let path = cache.process_path(self.process_id()).map(Path::to_owned);
        let icon = path.and_then(|path| {
            cache
                .executable_icons
                .entry(path)
                .or_insert_with_key(|path| extract_executable_icons_high_res(path))
                .clone()
        });
        let (icon, timed_out) = icon.map_or_else(|| self.window_icon(), |icon| (Some(icon), false));
        if !timed_out {
            cache.window_icons.insert(hwnd, icon.clone());
        }
        (icon, timed_out)
    }

    fn window_icon(&self) -> (Option<Vec<u8>>, bool) {
        let mut timed_out = false;
        for kind in [ICON_BIG, ICON_SMALL] {
            match self.request_icon(kind, 50) {
                WindowIconReply::Icon(icon) => {
                    if let Some(png) = hicon_to_png_bytes(icon) {
                        return (Some(png), false);
                    }
                }
                WindowIconReply::Empty => {}
                WindowIconReply::TimedOut => {
                    timed_out = true;
                    break;
                }
            }
        }
        let icon = [GCLP_HICON, GCLP_HICONSM]
            .into_iter()
            .map(|index| HICON(unsafe { GetClassLongPtrW(self.0, index) } as _))
            .filter(|icon| !icon.is_invalid())
            .find_map(hicon_to_png_bytes);
        let retry = icon.is_none() && timed_out;
        (icon, retry)
    }

    fn request_icon(&self, kind: u32, timeout_ms: u32) -> WindowIconReply {
        let mut result = 0;
        let sent = unsafe {
            SendMessageTimeoutW(
                self.0,
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                timeout_ms,
                Some(&mut result),
            )
        };
        if sent.0 == 0 {
            return WindowIconReply::TimedOut;
        }
        let icon = HICON(result as _);
        if icon.is_invalid() {
            WindowIconReply::Empty
        } else {
            WindowIconReply::Icon(icon)
        }
    }

    pub fn logical_size(&self) -> Option<LogicalSize> {
        let mut rect = RECT::default();

        unsafe {
            match GetProcessDpiAwareness(None) {
                Ok(PROCESS_PER_MONITOR_DPI_AWARE) => {}
                Err(e) => {
                    error!("Failed to get process DPI awareness: {e}");
                    return None;
                }
                Ok(v) => {
                    error!("Unsupported DPI awareness {v:?}");
                    return None;
                }
            }

            DwmGetWindowAttribute(
                self.0,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut rect).cast(),
                size_of::<RECT>() as u32,
            )
            .ok()?;

            const BASE_DPI: f64 = 96.0;
            let dpi = match GetDpiForWindow(self.0) {
                0 => BASE_DPI as u32,
                dpi => dpi,
            } as f64;
            let scale_factor = dpi / BASE_DPI;

            Some(LogicalSize {
                width: (rect.right - rect.left) as f64 / scale_factor,
                height: (rect.bottom - rect.top) as f64 / scale_factor,
            })
        }
    }

    pub fn physical_bounds(&self) -> Option<PhysicalBounds> {
        let mut rect = RECT::default();
        unsafe {
            match GetProcessDpiAwareness(None) {
                Ok(PROCESS_PER_MONITOR_DPI_AWARE) => {}
                Err(e) => {
                    error!("Failed to get process DPI awareness: {e}");
                    return None;
                }
                Ok(v) => {
                    error!("Unsupported DPI awareness {v:?}");
                    return None;
                }
            }

            DwmGetWindowAttribute(
                self.0,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut rect).cast(),
                size_of::<RECT>() as u32,
            )
            .ok()?;

            Some(PhysicalBounds {
                position: PhysicalPosition {
                    x: rect.left as f64,
                    y: rect.top as f64,
                },
                size: PhysicalSize {
                    width: (rect.right - rect.left) as f64,
                    height: (rect.bottom - rect.top) as f64,
                },
            })
        }
    }

    pub fn logical_bounds(&self) -> Option<LogicalBounds> {
        let physical_bounds = self.physical_bounds()?;

        const BASE_DPI: f64 = 96.0;
        let dpi = unsafe {
            match GetDpiForWindow(self.0) {
                0 => BASE_DPI as u32,
                dpi => dpi,
            }
        } as f64;
        let scale_factor = dpi / BASE_DPI;

        Some(LogicalBounds::new(
            LogicalPosition::new(
                physical_bounds.position().x() / scale_factor,
                physical_bounds.position().y() / scale_factor,
            ),
            LogicalSize::new(
                physical_bounds.size().width() / scale_factor,
                physical_bounds.size().height() / scale_factor,
            ),
        ))
    }

    pub fn physical_size(&self) -> Option<PhysicalSize> {
        Some(self.physical_bounds()?.size())
    }

    pub fn physical_position(&self) -> Option<PhysicalPosition> {
        Some(self.physical_bounds()?.position())
    }

    pub fn display(&self) -> Option<DisplayImpl> {
        let hwmonitor = unsafe { MonitorFromWindow(self.0, MONITOR_DEFAULTTONULL) };
        if hwmonitor.is_invalid() {
            None
        } else {
            Some(DisplayImpl(hwmonitor))
        }
    }

    pub fn name(&self) -> Option<String> {
        let len = unsafe { GetWindowTextLengthW(self.0) };

        if len <= 0 {
            return Some(String::new());
        }
        let mut name = vec![0u16; len as usize + 1];
        let copied = unsafe { GetWindowTextW(self.0, &mut name) };
        if copied <= 0 {
            return Some(String::new());
        }
        let copied = (copied as usize).min(name.len());
        let name = &name[..copied];
        let end = name.iter().position(|&ch| ch == 0).unwrap_or(copied);
        String::from_utf16(&name[..end]).ok()
    }

    pub fn is_on_screen(&self) -> bool {
        self.is_on_screen_with_cache(&mut WindowListCache::default())
    }

    fn is_on_screen_with_cache(&self, cache: &mut WindowListCache) -> bool {
        if !unsafe { IsWindowVisible(self.0) }.as_bool() {
            return false;
        }

        let mut pvattribute_cloaked = 0u32;
        unsafe {
            DwmGetWindowAttribute(
                self.0,
                DWMWA_CLOAKED,
                &mut pvattribute_cloaked as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            )
        }
        .ok();

        if pvattribute_cloaked != 0 {
            return false;
        }

        let Some(owner_process_path) = cache.process_path(self.process_id()) else {
            return false;
        };

        if owner_process_path.starts_with("C:\\Windows\\SystemApps") {
            return false;
        }

        true
    }

    pub fn is_valid(&self) -> bool {
        self.is_valid_with_cache(&mut WindowListCache::default())
    }

    fn is_valid_with_cache(&self, cache: &mut WindowListCache) -> bool {
        if !unsafe { IsWindowVisible(self.0).as_bool() } {
            return false;
        }

        let id = self.process_id();
        if id == unsafe { GetCurrentProcessId() } {
            return false;
        }

        if let Some(exe_path) = cache.process_path(id)
            && is_ignored_executable(exe_path)
        {
            return false;
        }

        let mut rect = RECT::default();
        let result = unsafe { GetClientRect(self.0, &mut rect) };
        if result.is_ok() {
            let styles = unsafe { GetWindowLongPtrW(self.0, GWL_STYLE) };
            let ex_styles = unsafe { GetWindowLongPtrW(self.0, GWL_EXSTYLE) };

            if (ex_styles & isize::try_from(WS_EX_TOOLWINDOW.0).unwrap()) != 0 {
                return false;
            }
            if (styles & isize::try_from(WS_CHILD.0).unwrap()) != 0 {
                return false;
            }
        } else {
            return false;
        }

        true
    }

    pub fn try_as_capture_item(&self) -> windows::core::Result<GraphicsCaptureItem> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        unsafe { interop.CreateForWindow(self.0) }
    }
}

const MAX_NATIVE_ICON_SIZE: i32 = 256;
type OwnedIcon = Owned<HICON>;

enum WindowIconReply {
    Icon(HICON),
    Empty,
    TimedOut,
}

// windows 0.60 binds the filename as &[u16; 260], but user32 accepts a NUL-terminated path.
#[link(name = "user32")]
unsafe extern "system" {
    fn PrivateExtractIconsW(
        path: PCWSTR,
        index: i32,
        width: i32,
        height: i32,
        icons: *mut HICON,
        ids: *mut u32,
        count: u32,
        flags: u32,
    ) -> u32;
}

fn extract_executable_icons_high_res(path: &Path) -> Option<Vec<u8>> {
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let extract = |index, size| {
        let mut icon = OwnedIcon::default();
        let count = unsafe {
            PrivateExtractIconsW(
                PCWSTR(wide_path.as_ptr()),
                index,
                size,
                size,
                &mut *icon,
                std::ptr::null_mut(),
                1,
                0,
            )
        };
        if count != 1 || icon.is_invalid() {
            return None;
        }
        IconBitmap::render(*icon)
    };

    if let Some(icon) = extract(0, MAX_NATIVE_ICON_SIZE) {
        return icon.into_png();
    }

    let count = unsafe { ExtractIconExW(PCWSTR(wide_path.as_ptr()), -1, None, None, 0) };
    if count == 0 || count == u32::MAX {
        return None;
    }

    let mut best: Option<IconBitmap> = None;
    for size in [MAX_NATIVE_ICON_SIZE, 128, 64, 48, 32, 16] {
        let first = i32::from(size == MAX_NATIVE_ICON_SIZE);
        for index in first..count.min(8) as i32 {
            let Some(icon) = extract(index, size) else {
                continue;
            };
            if icon.width >= 128 {
                return icon.into_png();
            }
            if best.as_ref().is_none_or(|saved| icon.width > saved.width) {
                best = Some(icon);
            }
        }
        if best.as_ref().is_some_and(|icon| icon.width >= size) {
            break;
        }
    }
    best?.into_png()
}

fn hicon_to_png_bytes(icon: HICON) -> Option<Vec<u8>> {
    IconBitmap::render(icon)?.into_png()
}

fn icon_layout(icon: HICON) -> Option<(i32, i32, bool)> {
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info) }.ok()?;
    let color = unsafe { Owned::new(info.hbmColor) };
    let mask = unsafe { Owned::new(info.hbmMask) };
    let monochrome = color.is_invalid();
    let bitmap = if monochrome { *mask } else { *color };
    let mut details = BITMAP::default();
    let copied = unsafe {
        GetObjectW(
            bitmap.into(),
            mem::size_of::<BITMAP>() as i32,
            Some(std::ptr::from_mut(&mut details).cast()),
        )
    };
    let width = details.bmWidth;
    let height = if monochrome {
        details.bmHeight / 2
    } else {
        details.bmHeight
    };
    (copied != 0 && width > 0 && height > 0).then_some((
        width.min(MAX_NATIVE_ICON_SIZE),
        height.min(MAX_NATIVE_ICON_SIZE),
        monochrome || details.bmBitsPixel < 32,
    ))
}

struct IconBitmap {
    _dib: Owned<HBITMAP>,
    bits: std::ptr::NonNull<[u8]>,
    width: i32,
    height: i32,
}

impl IconBitmap {
    fn render(icon: HICON) -> Option<Self> {
        let (width, height, needs_mask) = icon_layout(icon)?;
        if let Some(bitmap) = Self::render_surface(icon, width, height, needs_mask) {
            return Some(bitmap);
        }
        (!needs_mask)
            .then(|| Self::render_surface(icon, width, height, true))
            .flatten()
    }

    fn render_surface(icon: HICON, width: i32, height: i32, needs_mask: bool) -> Option<Self> {
        let dib_height = if needs_mask { height * 2 } else { height };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -dib_height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let dib = unsafe {
            Owned::new(CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?)
        };
        if bits.is_null() {
            return None;
        }

        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let old = SelectObject(dc, (*dib).into());
            let drawn = !old.is_invalid()
                && DrawIconEx(dc, 0, 0, icon, width, height, 0, None, DI_NORMAL).is_ok()
                && (!needs_mask
                    || DrawIconEx(dc, 0, height, icon, width, height, 0, None, DI_MASK).is_ok())
                && GdiFlush().as_bool();
            if !old.is_invalid() {
                let _ = SelectObject(dc, old);
            }
            let _ = DeleteDC(dc);
            if !drawn {
                return None;
            }
        }

        // A top-down 32-bit DIB has no row padding. Legacy icons use the lower half for the AND mask.
        let bits = unsafe {
            std::slice::from_raw_parts_mut(bits.cast::<u8>(), (width * dib_height * 4) as usize)
        };
        let (pixels, mask) = bits.split_at_mut((width * height * 4) as usize);
        if needs_mask {
            for (px, mask_px) in pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                px[3] = !mask_px[0];
            }
        }
        if !pixels.chunks_exact(4).any(|px| px[3] != 0) {
            return None;
        }
        Some(Self {
            _dib: dib,
            bits: pixels.into(),
            width,
            height,
        })
    }

    fn into_png(mut self) -> Option<Vec<u8>> {
        let (width, height) = (self.width as u32, self.height as u32);
        let pixels = unsafe { self.bits.as_mut() };
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Sub)
            .write_image(pixels, width, height, image::ColorType::Rgba8)
            .ok()?;
        Some(png)
    }
}

fn is_ignored_executable(path: &Path) -> bool {
    path.file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            IGNORED_EXES
                .iter()
                .any(|ignored| name.eq_ignore_ascii_case(ignored))
        })
}

fn is_window_valid_for_enumeration(
    hwnd: HWND,
    current_process_id: u32,
    cache: &mut WindowListCache,
) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }

        let mut process_id = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut process_id));
        if process_id == current_process_id {
            return false;
        }

        if let Some(exe_path) = cache.process_path(process_id)
            && is_ignored_executable(exe_path)
        {
            return false;
        }

        true
    }
}

fn is_window_valid_for_topmost_selection(
    hwnd: HWND,
    current_process_id: u32,
    point: POINT,
) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }

        let mut process_id = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut process_id));
        if process_id == current_process_id {
            return false;
        }

        if let Ok(exe_path) = pid_to_exe_path(process_id)
            && let Some(exe_name) = exe_path.file_name().and_then(|n| n.to_str())
        {
            let exe_name_lower = exe_name.to_lowercase();
            if exe_name_lower.contains("webview2")
                || exe_name_lower.contains("msedgewebview2")
                || exe_name_lower.contains("cap")
            {
                return false;
            }
        }

        // Check if point is actually in this window
        if !is_point_in_window(hwnd, point) {
            return false;
        }

        // Skip certain window classes that should be ignored
        let mut class_name = [0u16; 256];
        let len = GetClassNameW(hwnd, &mut class_name);
        if len > 0 {
            let class_name_str = String::from_utf16_lossy(&class_name[..len as usize]);
            match class_name_str.as_str() {
                "Shell_TrayWnd" | "Button" | "Tooltip" | "ToolTips_Class32" => return false,
                _ => {}
            }
        }

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TRANSPARENT.0) != 0 || (ex_style & WS_EX_LAYERED.0) != 0 {
            if (ex_style & WS_EX_LAYERED.0) != 0 {
                let mut alpha = 0u8;
                let mut color_key = 0u32;
                let mut flags = 0u32;
                if GetLayeredWindowAttributes(
                    hwnd,
                    Some(&mut color_key as *mut u32 as *mut _),
                    Some(&mut alpha),
                    Some(&mut flags as *mut u32 as *mut _),
                )
                .is_ok()
                    && alpha < 50
                {
                    return false;
                }
            } else {
                return false;
            }
        }

        true
    }
}

fn is_point_in_window(hwnd: HWND, point: POINT) -> bool {
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            point.x >= rect.left
                && point.x < rect.right
                && point.y >= rect.top
                && point.y < rect.bottom
        } else {
            false
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct DisplayIdImpl(u64);

impl std::fmt::Display for DisplayIdImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for DisplayIdImpl {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse()
            .map(Self)
            .map_err(|_| "Invalid display ID".to_string())
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct WindowIdImpl(u64);

impl std::fmt::Display for WindowIdImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for WindowIdImpl {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse()
            .map(Self)
            .map_err(|_| "Invalid window ID".to_string())
    }
}

unsafe fn pid_to_exe_path(pid: u32) -> Result<PathBuf, windows::core::Error> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }?;
    if handle.is_invalid() {
        tracing::error!("Invalid PID {}", pid);
    }
    let mut lpexename = [0u16; 1024];
    let mut lpdwsize = lpexename.len() as u32;

    let query = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT::default(),
            PWSTR(lpexename.as_mut_ptr()),
            &mut lpdwsize,
        )
    };
    unsafe { CloseHandle(handle) }.ok();
    query?;

    let os_str = &OsString::from_wide(&lpexename[..lpdwsize as usize]);
    Ok(PathBuf::from(os_str))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_icon(bytes: &[u8]) -> image::RgbaImage {
        let image =
            image::load_from_memory_with_format(bytes, image::ImageFormat::Png).expect("valid PNG");
        assert_eq!(image.color(), image::ColorType::Rgba8);
        let rgba = image.into_rgba8();
        assert!(rgba.pixels().any(|pixel| pixel[3] != 0));
        rgba
    }

    #[test]
    fn extracts_explorer_icon_at_most_256_pixels() {
        let explorer = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
        let icon = extract_executable_icons_high_res(&explorer).expect("Explorer icon");
        let image = decode_icon(&icon);
        assert!(image.width() <= 256 && image.height() <= 256);
    }

    #[test]
    fn missing_and_long_executable_paths_have_no_icon() {
        let missing = std::env::temp_dir().join("scap-targets-missing-executable.exe");
        assert!(extract_executable_icons_high_res(&missing).is_none());
        let long = missing.join("x".repeat(260)).join("missing.exe");
        assert!(extract_executable_icons_high_res(&long).is_none());
    }

    #[test]
    fn renders_32_bit_icons_in_rgba_order() {
        use windows::Win32::UI::WindowsAndMessaging::CreateIcon;

        let mask = [0u8; 32];
        let color = [0x1e_u8, 0x42, 0x73, 0xff].repeat(16 * 16);
        let icon = unsafe {
            OwnedIcon::new(CreateIcon(None, 16, 16, 1, 32, mask.as_ptr(), color.as_ptr()).unwrap())
        };
        let image = decode_icon(&hicon_to_png_bytes(*icon).expect("render ARGB icon"));
        assert_eq!(image.dimensions(), (16, 16));
        assert_eq!(image.get_pixel(0, 0).0, [0x73, 0x42, 0x1e, 0xff]);
    }

    #[test]
    fn renders_32_bit_masked_icon_without_alpha() {
        use windows::Win32::UI::WindowsAndMessaging::CreateIcon;

        let mask = [0xff_u8, 0x00].repeat(16);
        let color = [0x1e_u8, 0x42, 0x73, 0x00].repeat(16 * 16);
        let icon = unsafe {
            OwnedIcon::new(CreateIcon(None, 16, 16, 1, 32, mask.as_ptr(), color.as_ptr()).unwrap())
        };
        let image = decode_icon(&hicon_to_png_bytes(*icon).expect("render 32-bit masked icon"));
        assert_eq!(image.dimensions(), (16, 16));
        assert_eq!(image.get_pixel(0, 0)[3], 0);
        assert_eq!(image.get_pixel(15, 0).0, [0x73, 0x42, 0x1e, 0xff]);

        let blank_mask = [0xff_u8; 32];
        let blank_color = [0u8; 16 * 16 * 4];
        let blank = unsafe {
            OwnedIcon::new(
                CreateIcon(
                    None,
                    16,
                    16,
                    1,
                    32,
                    blank_mask.as_ptr(),
                    blank_color.as_ptr(),
                )
                .unwrap(),
            )
        };
        assert!(hicon_to_png_bytes(*blank).is_none());
    }

    #[test]
    fn monochrome_icon_uses_half_the_mask_height() {
        use windows::Win32::UI::WindowsAndMessaging::CreateIcon;

        let mask = [0xffu8, 0].repeat(16);
        let xor = [0, 0xffu8].repeat(16);
        let icon = unsafe {
            OwnedIcon::new(CreateIcon(None, 16, 16, 1, 1, mask.as_ptr(), xor.as_ptr()).unwrap())
        };
        let image = decode_icon(&hicon_to_png_bytes(*icon).expect("render monochrome icon"));
        assert_eq!(image.dimensions(), (16, 16));
        assert_eq!(image.get_pixel(0, 0)[3], 0);
        assert_eq!(image.get_pixel(15, 0).0, [255; 4]);
    }

    #[test]
    fn renders_distinct_system_icons_as_rgba() {
        use windows::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, IDI_WARNING, LoadIconW};

        let [application, warning] = [IDI_APPLICATION, IDI_WARNING].map(|resource| {
            let icon = unsafe { LoadIconW(None, resource) }.expect("load shared icon");
            decode_icon(&hicon_to_png_bytes(icon).expect("render shared icon"))
        });
        assert_ne!(application, warning);
    }

    #[test]
    fn panel_follows_the_gdi_source_and_rejects_mirrored_or_unknown_outputs() {
        use windows::Win32::Devices::Display::{
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL as external,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER as unknown,
        };
        let mut first = [0; 32];
        first[0] = 1;
        let mut second = [0; 32];
        second[0] = 2;
        for internal in [
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
        ] {
            let targets = [(first, external), (second, internal)];
            assert!(!internal_panel_for_device(&first, targets));
            assert!(internal_panel_for_device(&second, targets));
            assert!(!internal_panel_for_device(&first, [(second, internal)]));
            assert!(!internal_panel_for_device(
                &first,
                [(first, internal), (first, external)]
            ));
        }
        assert!(!internal_panel_for_device(&first, [(first, unknown)]));
    }

    #[test]
    fn ignored_executables_match_stems_without_excluding_other_apps() {
        for name in ["cap.exe", "CAP.EXE", "WebView2.exe", "msedgewebview2.exe"] {
            assert!(is_ignored_executable(&Path::new(r"C:\Apps").join(name)));
        }
        for name in ["camoufox.exe", "firefox.exe", "inkscape.exe", "capture.exe"] {
            assert!(!is_ignored_executable(&Path::new(r"C:\Apps").join(name)));
        }
    }
}
