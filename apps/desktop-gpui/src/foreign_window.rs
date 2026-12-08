//! Moving, resizing and raising another app's window for the picker. Frames
//! are relative to a display, in the units `HoveredWindow::bounds` uses there:
//! logical points on macOS and Windows, pixels on X11.

use scap_targets::{DisplayId, WindowId};

use crate::target_overlay::AreaRect;

/// Whether the picker can shape other apps' windows here. Wayland gives no
/// client that power; macOS needs the Accessibility permission Cap holds.
pub fn can_arrange() -> bool {
    imp::can_arrange()
}

/// Move and resize window `id` to `frame`, relative to display `display`.
/// The app may clamp the result (minimum sizes, grid snapping): re-read the
/// window afterwards rather than trusting `frame`.
pub fn arrange(id: &WindowId, display: &DisplayId, frame: AreaRect) -> bool {
    let Some(display) = scap_targets::Display::from_id(display) else {
        return false;
    };
    imp::arrange(id, &display, frame)
}

pub fn raise(id: &WindowId) -> bool {
    imp::raise(id)
}

type Job = Box<dyn FnOnce() + Send>;

/// Run `job` after every job queued before it, on one worker thread. Moves
/// and restores go through here so a cancel's restore can never land before
/// a move the user started first.
pub fn in_order<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> impl std::future::Future<Output = Option<T>> {
    static QUEUE: std::sync::OnceLock<flume::Sender<Job>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (sender, receiver) = flume::unbounded::<Job>();
        let spawned = std::thread::Builder::new()
            .name("cap-window-arrange".into())
            .spawn(move || {
                for job in receiver.iter() {
                    job();
                }
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "could not start the window arrange thread");
        }
        sender
    });
    let (done, result) = flume::bounded(1);
    let queued = queue.send(Box::new(move || {
        let _ = done.send(job());
    }));
    async move {
        queued.ok()?;
        result.recv_async().await.ok()
    }
}

/// How a window sits beyond its bounds (maximized, or full screen on X11),
/// where bounds alone cannot put it back.
#[derive(Clone, Copy)]
pub struct Placement(imp::RawPlacement);

pub fn placement(id: &WindowId) -> Option<Placement> {
    imp::placement(id).map(Placement)
}

/// Put `windows` back off the main thread (a move waits on the target app),
/// queued behind any move still running so it cannot land after them.
pub fn put_back_all(
    windows: Vec<crate::target_overlay::ArrangedWindow>,
    executor: &gpui::BackgroundExecutor,
) {
    if windows.is_empty() {
        return;
    }
    executor
        .spawn(in_order(move || {
            for window in windows {
                put_back(&window);
            }
        }))
        .detach();
}

pub fn put_back(original: &crate::target_overlay::ArrangedWindow) -> bool {
    let window = &original.window;
    if let Some(placement) = original.placement
        && imp::restore_placement(&window.id, &placement.0)
    {
        return true;
    }
    arrange(&window.id, &window.display_id, window.bounds)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    use core_foundation::array::CFArray;
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::string::{CFString, CFStringRef};

    use super::*;

    type AXUIElementRef = *const c_void;
    type AXValueRef = *const c_void;
    type AXError = i32;

    const AX_SUCCESS: AXError = 0;
    const AX_VALUE_CG_POINT: u32 = 1;
    const AX_VALUE_CG_SIZE: u32 = 2;

    #[repr(C)]
    struct Point {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    struct Size {
        width: f64,
        height: f64,
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
        fn AXUIElementCopyAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: *mut CFTypeRef,
        ) -> AXError;
        fn AXUIElementSetAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: CFTypeRef,
        ) -> AXError;
        fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
        fn AXValueCreate(kind: u32, value: *const c_void) -> AXValueRef;
        /// Private but stable since 10.6, and the only way to tie an AX
        /// window to its CGWindowID.
        fn _AXUIElementGetWindow(element: AXUIElementRef, id: *mut u32) -> AXError;
    }

    pub fn can_arrange() -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    pub type RawPlacement = std::convert::Infallible;

    pub fn placement(_: &WindowId) -> Option<RawPlacement> {
        None
    }

    pub fn restore_placement(_: &WindowId, placement: &RawPlacement) -> bool {
        match *placement {}
    }

    /// The AX element of window `id`, owned by the returned `CFType`.
    fn ax_window(id: &WindowId) -> Option<CFType> {
        let window = scap_targets::Window::from_id(id)?;
        let pid = window.raw_handle().owner_pid()?;
        let number: u32 = id.to_string().parse().ok()?;
        let app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateApplication(pid)) };
        let windows = unsafe {
            let mut value: CFTypeRef = std::ptr::null();
            let attribute = CFString::from_static_string("AXWindows");
            if AXUIElementCopyAttributeValue(
                app.as_CFTypeRef(),
                attribute.as_concrete_TypeRef(),
                &mut value,
            ) != AX_SUCCESS
                || value.is_null()
            {
                return None;
            }
            CFArray::<CFType>::wrap_under_create_rule(value as _)
        };
        windows.iter().find_map(|element| {
            let mut found = 0;
            let ok = unsafe { _AXUIElementGetWindow(element.as_CFTypeRef(), &mut found) };
            (ok == AX_SUCCESS && found == number).then(|| element.clone())
        })
    }

    fn set(element: &CFType, attribute: &'static str, kind: u32, value: *const c_void) -> bool {
        unsafe {
            let value = AXValueCreate(kind, value);
            if value.is_null() {
                return false;
            }
            let value = CFType::wrap_under_create_rule(value);
            let attribute = CFString::from_static_string(attribute);
            AXUIElementSetAttributeValue(
                element.as_CFTypeRef(),
                attribute.as_concrete_TypeRef(),
                value.as_CFTypeRef(),
            ) == AX_SUCCESS
        }
    }

    pub fn arrange(id: &WindowId, display: &scap_targets::Display, frame: AreaRect) -> bool {
        let Some(origin) = display.raw_handle().logical_bounds().map(|b| b.position()) else {
            return false;
        };
        let Some(element) = ax_window(id) else {
            tracing::warn!(%id, "arrange window: no accessibility element");
            return false;
        };
        let point = Point {
            x: origin.x() + f64::from(frame.x),
            y: origin.y() + f64::from(frame.y),
        };
        let size = Size {
            width: f64::from(frame.width),
            height: f64::from(frame.height),
        };
        let point = &point as *const Point as *const c_void;
        let size = &size as *const Size as *const c_void;
        // Position first so a growing window is not clamped by the screen
        // edge it starts against, then again because some apps re-centre
        // after a resize.
        let moved = set(&element, "AXPosition", AX_VALUE_CG_POINT, point);
        let sized = set(&element, "AXSize", AX_VALUE_CG_SIZE, size);
        set(&element, "AXPosition", AX_VALUE_CG_POINT, point);
        if !(moved && sized) {
            tracing::warn!(%id, moved, sized, "arrange window: the app refused part of the frame");
        }
        moved || sized
    }

    pub fn raise(id: &WindowId) -> bool {
        if let Some(element) = ax_window(id) {
            let action = CFString::from_static_string("AXRaise");
            unsafe {
                AXUIElementPerformAction(element.as_CFTypeRef(), action.as_concrete_TypeRef());
            }
        }
        crate::platform::focus_capture_target_window(id)
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::{
            GetWindowPlacement, GetWindowRect, IsZoomed, SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER,
            SetWindowPlacement, SetWindowPos, ShowWindow, WINDOWPLACEMENT,
        },
    };

    use super::*;

    pub fn can_arrange() -> bool {
        true
    }

    pub type RawPlacement = WINDOWPLACEMENT;

    /// Only a maximized window needs its placement: resizing restores it,
    /// and its bounds then put it back as a large normal window.
    pub fn placement(id: &WindowId) -> Option<RawPlacement> {
        let hwnd = hwnd(id)?;
        unsafe {
            if IsZoomed(hwnd) == 0 {
                return None;
            }
            let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
            placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            (GetWindowPlacement(hwnd, &mut placement) != 0).then_some(placement)
        }
    }

    pub fn restore_placement(id: &WindowId, placement: &RawPlacement) -> bool {
        let Some(hwnd) = hwnd(id) else {
            return false;
        };
        unsafe { SetWindowPlacement(hwnd, placement) != 0 }
    }

    fn hwnd(id: &WindowId) -> Option<HWND> {
        let window = scap_targets::Window::from_id(id)?;
        let hwnd = window.raw_handle().inner().0 as HWND;
        (!hwnd.is_null()).then_some(hwnd)
    }

    pub fn arrange(id: &WindowId, display: &scap_targets::Display, frame: AreaRect) -> bool {
        let Some(hwnd) = hwnd(id) else {
            return false;
        };
        let (Some(physical), Some(logical)) = (
            display.raw_handle().physical_bounds(),
            display.raw_handle().logical_bounds(),
        ) else {
            return false;
        };
        let scale = physical.size().width() / logical.size().width().max(1.);
        let x = physical.position().x() + f64::from(frame.x) * scale;
        let y = physical.position().y() + f64::from(frame.y) * scale;
        let width = f64::from(frame.width) * scale;
        let height = f64::from(frame.height) * scale;
        unsafe {
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            // `frame` is the visible window (DWM's extended frame bounds,
            // what scap-targets reports); SetWindowPos also counts the
            // invisible resize borders around it.
            let mut outer: RECT = std::mem::zeroed();
            let mut visible: RECT = std::mem::zeroed();
            let (left, top, right, bottom) = if GetWindowRect(hwnd, &mut outer) != 0
                && DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                    &mut visible as *mut RECT as *mut _,
                    std::mem::size_of::<RECT>() as u32,
                ) == 0
            {
                (
                    visible.left - outer.left,
                    visible.top - outer.top,
                    outer.right - visible.right,
                    outer.bottom - visible.bottom,
                )
            } else {
                (0, 0, 0, 0)
            };
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                x.round() as i32 - left,
                y.round() as i32 - top,
                width.round() as i32 + left + right,
                height.round() as i32 + top + bottom,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) != 0
        }
    }

    pub fn raise(id: &WindowId) -> bool {
        crate::platform::focus_capture_target_window(id)
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask};
    use x11rb::rust_connection::RustConnection;

    use super::*;

    pub fn can_arrange() -> bool {
        !cap_recording::screenshot::uses_wayland_portal()
    }

    /// The window manager states that a window's bounds alone cannot put
    /// back: maximized (either way) and full screen.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct RawPlacement {
        maximized_vert: bool,
        maximized_horz: bool,
        fullscreen: bool,
    }

    impl RawPlacement {
        fn any(self) -> bool {
            self.maximized_vert || self.maximized_horz || self.fullscreen
        }
    }

    const MAXIMIZED_VERT: &[u8] = b"_NET_WM_STATE_MAXIMIZED_VERT";
    const MAXIMIZED_HORZ: &[u8] = b"_NET_WM_STATE_MAXIMIZED_HORZ";
    const FULLSCREEN: &[u8] = b"_NET_WM_STATE_FULLSCREEN";
    const STATE_REMOVE: u32 = 0;
    const STATE_ADD: u32 = 1;
    /// How long a move waits for the window manager to take a window out of
    /// maximized or full screen before it moves the window anyway.
    const STATE_WAIT: Duration = Duration::from_millis(500);

    /// A client area in root pixels: x, y, width, height.
    type Frame = (i32, i32, u32, u32);

    /// Where the window manager put each window the picker took out of
    /// maximized or full screen. Putting it back starts from there, so
    /// un-maximizing it later still lands where the user had it.
    static NORMAL: Mutex<Option<HashMap<u32, Frame>>> = Mutex::new(None);

    fn atom(connection: &RustConnection, name: &[u8]) -> anyhow::Result<u32> {
        Ok(connection.intern_atom(false, name)?.reply()?.atom)
    }

    fn read_placement(connection: &RustConnection, window: u32) -> anyhow::Result<RawPlacement> {
        let state = atom(connection, b"_NET_WM_STATE")?;
        let (vert, horz, full) = (
            atom(connection, MAXIMIZED_VERT)?,
            atom(connection, MAXIMIZED_HORZ)?,
            atom(connection, FULLSCREEN)?,
        );
        let reply = connection
            .get_property(false, window, state, AtomEnum::ATOM, 0, 64)?
            .reply()?;
        let atoms: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();
        Ok(RawPlacement {
            maximized_vert: atoms.contains(&vert),
            maximized_horz: atoms.contains(&horz),
            fullscreen: atoms.contains(&full),
        })
    }

    pub fn placement(id: &WindowId) -> Option<RawPlacement> {
        let window = id.to_string().parse::<u32>().ok()?;
        let (connection, _) = x11rb::connect(None).ok()?;
        read_placement(&connection, window)
            .inspect_err(|error| tracing::debug!(%error, %id, "window state not read"))
            .ok()
            .filter(|placement| placement.any())
    }

    /// Put `placement` back: the frame the window had before the picker took
    /// it out of that state, then the state itself.
    pub fn restore_placement(id: &WindowId, placement: &RawPlacement) -> bool {
        let Ok(window) = id.to_string().parse::<u32>() else {
            return false;
        };
        let restore = || -> anyhow::Result<()> {
            let (connection, screen) = x11rb::connect(None)?;
            let root = connection.setup().roots[screen].root;
            let normal = NORMAL
                .lock()
                .ok()
                .and_then(|mut normal| normal.as_mut()?.remove(&window));
            if let Some(frame) = normal {
                move_resize(&connection, root, window, frame)?;
            }
            change_state(&connection, root, window, STATE_ADD, *placement)
        };
        restore()
            .inspect_err(|error| tracing::warn!(%error, %id, "window state not put back"))
            .is_ok()
    }

    fn send(
        connection: &RustConnection,
        root: u32,
        window: u32,
        message: &[u8],
        data: [u32; 5],
    ) -> anyhow::Result<()> {
        let event = ClientMessageEvent::new(32, window, atom(connection, message)?, data);
        connection
            .send_event(
                false,
                root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                event,
            )?
            .check()?;
        connection.flush()?;
        Ok(())
    }

    /// Ask the window manager to add or remove the states set in `states`,
    /// as a pager does (source 2).
    fn change_state(
        connection: &RustConnection,
        root: u32,
        window: u32,
        action: u32,
        states: RawPlacement,
    ) -> anyhow::Result<()> {
        let mut maximized = Vec::new();
        if states.maximized_vert {
            maximized.push(atom(connection, MAXIMIZED_VERT)?);
        }
        if states.maximized_horz {
            maximized.push(atom(connection, MAXIMIZED_HORZ)?);
        }
        if let Some(&first) = maximized.first() {
            let second = maximized.get(1).copied().unwrap_or(0);
            send(
                connection,
                root,
                window,
                b"_NET_WM_STATE",
                [action, first, second, 2, 0],
            )?;
        }
        if states.fullscreen {
            let full = atom(connection, FULLSCREEN)?;
            send(
                connection,
                root,
                window,
                b"_NET_WM_STATE",
                [action, full, 0, 2, 0],
            )?;
        }
        Ok(())
    }

    /// The window's client area in root pixels.
    fn frame(connection: &RustConnection, root: u32, window: u32) -> anyhow::Result<Frame> {
        let geometry = connection.get_geometry(window)?.reply()?;
        let origin = connection
            .translate_coordinates(window, root, 0, 0)?
            .reply()?;
        Ok((
            i32::from(origin.dst_x),
            i32::from(origin.dst_y),
            u32::from(geometry.width),
            u32::from(geometry.height),
        ))
    }

    fn request_move_resize(
        connection: &RustConnection,
        root: u32,
        window: u32,
        (x, y, width, height): Frame,
    ) -> anyhow::Result<()> {
        // StaticGravity, so x/y place the client area as scap-targets
        // measures it; x, y, width and height present; from a pager.
        const STATIC_GRAVITY: u32 = 10;
        let flags = STATIC_GRAVITY | (0b1111 << 8) | (2 << 12);
        send(
            connection,
            root,
            window,
            b"_NET_MOVERESIZE_WINDOW",
            [flags, x as u32, y as u32, width.max(1), height.max(1)],
        )
    }

    /// The frame `window` shows once the window manager has handled a move
    /// from `before`, or `before` if it did not move in time.
    fn landed(
        connection: &RustConnection,
        root: u32,
        window: u32,
        before: Frame,
    ) -> anyhow::Result<Frame> {
        let deadline = Instant::now() + STATE_WAIT;
        let mut now = frame(connection, root, window)?;
        while now == before && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(16));
            now = frame(connection, root, window)?;
        }
        Ok(now)
    }

    /// Move and resize the client area to `target`. Window managers read a
    /// static-gravity origin differently (Openbox lands it a pixel off), so
    /// where the window landed decides one corrected request.
    fn move_resize(
        connection: &RustConnection,
        root: u32,
        window: u32,
        target: Frame,
    ) -> anyhow::Result<()> {
        let before = frame(connection, root, window)?;
        if before == target {
            return Ok(());
        }
        request_move_resize(connection, root, window, target)?;
        let after = landed(connection, root, window, before)?;
        if let Some(corrected) = corrected_origin(target, after) {
            request_move_resize(connection, root, window, corrected)?;
            landed(connection, root, window, after)?;
        }
        Ok(())
    }

    /// The request that puts a window at `target` when asking for `target`
    /// put it at `landed`: the origin less the offset the window manager
    /// added. None when it is already there, or when the offset is too large
    /// to be a misread origin (the window manager kept it on screen, say).
    fn corrected_origin(target: Frame, landed: Frame) -> Option<Frame> {
        const MAX_OFFSET: i32 = 64;
        let (dx, dy) = (landed.0 - target.0, landed.1 - target.1);
        ((dx, dy) != (0, 0) && dx.abs() <= MAX_OFFSET && dy.abs() <= MAX_OFFSET).then_some((
            target.0 - dx,
            target.1 - dy,
            target.2,
            target.3,
        ))
    }

    /// A maximized or full screen window ignores moves: take it out of that
    /// state first, and remember where the window manager put it.
    fn leave_state(connection: &RustConnection, root: u32, window: u32) -> anyhow::Result<()> {
        let placement = read_placement(connection, window)?;
        if !placement.any() {
            return Ok(());
        }
        change_state(connection, root, window, STATE_REMOVE, placement)?;
        let deadline = Instant::now() + STATE_WAIT;
        while read_placement(connection, window)?.any() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(16));
        }
        let normal = frame(connection, root, window)?;
        if let Ok(mut map) = NORMAL.lock() {
            let map = map.get_or_insert_with(HashMap::new);
            // A move a recording kept never comes back through
            // `restore_placement`: drop the frames of windows that are gone.
            map.retain(|&saved, _| exists(connection, saved));
            map.insert(window, normal);
        }
        Ok(())
    }

    fn exists(connection: &RustConnection, window: u32) -> bool {
        connection
            .get_geometry(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some()
    }

    pub fn arrange(id: &WindowId, display: &scap_targets::Display, frame: AreaRect) -> bool {
        if !can_arrange() {
            return false;
        }
        let Ok(window) = id.to_string().parse::<u32>() else {
            return false;
        };
        let Some(origin) = display.raw_handle().physical_bounds().map(|b| b.position()) else {
            return false;
        };
        let target = (
            (origin.x() + f64::from(frame.x)).round() as i32,
            (origin.y() + f64::from(frame.y)).round() as i32,
            frame.width.round().max(1.) as u32,
            frame.height.round().max(1.) as u32,
        );
        let arrange = || -> anyhow::Result<()> {
            let (connection, screen) = x11rb::connect(None)?;
            let root = connection.setup().roots[screen].root;
            leave_state(&connection, root, window)?;
            move_resize(&connection, root, window, target)
        };
        match arrange() {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, %id, "arrange window: the window manager refused");
                false
            }
        }
    }

    pub fn raise(id: &WindowId) -> bool {
        let Ok(window) = id.to_string().parse::<u32>() else {
            return false;
        };
        let raise = || -> anyhow::Result<()> {
            let (connection, screen) = x11rb::connect(None)?;
            let root = connection.setup().roots[screen].root;
            send(
                &connection,
                root,
                window,
                b"_NET_ACTIVE_WINDOW",
                [2, 0, 0, 0, 0],
            )
        };
        raise().is_ok()
    }

    #[cfg(test)]
    mod tests {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass,
        };
        use x11rb::wrapper::ConnectionExt as _;

        use super::*;

        /// A window with `_NET_WM_STATE` set the way a window manager sets
        /// it. None (the test is skipped) when no X server is reachable.
        fn window_with_state(names: &[&[u8]]) -> Option<(RustConnection, WindowId)> {
            if std::env::var_os("DISPLAY").is_none() {
                eprintln!("no X display; skipping");
                return None;
            }
            let (connection, screen) = x11rb::connect(None).ok()?;
            let root = connection.setup().roots[screen].root;
            let window = connection.generate_id().ok()?;
            connection
                .create_window(
                    0,
                    window,
                    root,
                    0,
                    0,
                    64,
                    64,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    0,
                    &CreateWindowAux::new(),
                )
                .ok()?
                .check()
                .ok()?;
            let state = atom(&connection, b"_NET_WM_STATE").ok()?;
            let atoms = names
                .iter()
                .map(|name| atom(&connection, name))
                .collect::<anyhow::Result<Vec<u32>>>()
                .ok()?;
            connection
                .change_property32(PropMode::REPLACE, window, state, AtomEnum::ATOM, &atoms)
                .ok()?
                .check()
                .ok()?;
            connection.flush().ok()?;
            Some((connection, window.to_string().parse().ok()?))
        }

        fn placement_of(id: &WindowId) -> Option<RawPlacement> {
            crate::foreign_window::placement(id).map(|placement| placement.0)
        }

        #[test]
        fn a_window_manager_offset_is_taken_off_the_next_request() {
            let target = (200, 150, 480, 270);
            assert_eq!(
                corrected_origin(target, (201, 151, 480, 270)),
                Some((199, 149, 480, 270))
            );
            assert_eq!(corrected_origin(target, target), None);
            // Kept on screen far from where it was asked to go: not a misread.
            assert_eq!(corrected_origin(target, (900, 150, 480, 270)), None);
        }

        #[test]
        fn a_closed_window_does_not_keep_its_saved_frame() {
            let Some((connection, gone)) = window_with_state(&[MAXIMIZED_VERT, MAXIMIZED_HORZ])
            else {
                return;
            };
            let Some((_other_connection, open)) =
                window_with_state(&[MAXIMIZED_VERT, MAXIMIZED_HORZ])
            else {
                return;
            };
            let (gone, open): (u32, u32) = (
                gone.to_string().parse().unwrap(),
                open.to_string().parse().unwrap(),
            );
            let root = connection.setup().roots[0].root;
            leave_state(&connection, root, gone).unwrap();
            connection.destroy_window(gone).unwrap().check().unwrap();
            leave_state(&connection, root, open).unwrap();
            let saved: Vec<u32> = NORMAL
                .lock()
                .unwrap()
                .as_ref()
                .map(|map| map.keys().copied().collect())
                .unwrap_or_default();
            assert!(saved.contains(&open));
            assert!(!saved.contains(&gone));
        }

        #[test]
        fn a_maximized_x11_window_keeps_its_state_to_put_back() {
            let Some((_connection, id)) = window_with_state(&[MAXIMIZED_VERT, MAXIMIZED_HORZ])
            else {
                return;
            };
            assert_eq!(
                placement_of(&id),
                Some(RawPlacement {
                    maximized_vert: true,
                    maximized_horz: true,
                    fullscreen: false,
                })
            );
        }

        #[test]
        fn a_full_screen_x11_window_keeps_its_state_to_put_back() {
            let Some((_connection, id)) = window_with_state(&[FULLSCREEN]) else {
                return;
            };
            assert_eq!(
                placement_of(&id),
                Some(RawPlacement {
                    maximized_vert: false,
                    maximized_horz: false,
                    fullscreen: true,
                })
            );
        }

        #[test]
        fn a_normal_x11_window_is_put_back_by_its_bounds() {
            let Some((_connection, id)) = window_with_state(&[]) else {
                return;
            };
            assert_eq!(placement_of(&id), None);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn queued_jobs_run_in_the_order_they_were_queued() {
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let slow = order.clone();
        let first = super::in_order(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            slow.lock().unwrap().push("move");
        });
        let fast = order.clone();
        let second = super::in_order(move || fast.lock().unwrap().push("restore"));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(second.await, Some(()));
            assert_eq!(first.await, Some(()));
        });
        assert_eq!(*order.lock().unwrap(), ["move", "restore"]);
    }
}
