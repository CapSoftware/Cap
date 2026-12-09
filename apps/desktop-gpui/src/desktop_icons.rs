#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global};

use crate::store;

#[cfg(target_os = "linux")]
pub mod linux;

/// Whether Cap can hide the desktop icons here: always on macOS and Windows;
/// on Linux where the desktop draws icons Cap knows how to turn off.
pub fn supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::desktop().is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        cfg!(any(target_os = "macos", target_os = "windows"))
    }
}

pub const WHILE_CAPTURING_KEY: &str = "hideDesktopIconsWhileCapturing";

/// How long a capture waits for the icons to go. Linux waits for the desktop
/// to stop drawing them (GNOME ends a whole program), which takes longer.
pub const COVER_TIMEOUT: Duration =
    Duration::from_millis(if cfg!(target_os = "linux") { 1500 } else { 600 });

const RELEASE_POLL: Duration = Duration::from_millis(300);

pub fn hide_while_capturing() -> bool {
    supported()
        && store::store_section(store::GENERAL_SETTINGS)
            .get(WHILE_CAPTURING_KEY)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
}

#[derive(Default)]
struct DesktopIcons {
    by_user: bool,
    for_capture: bool,
    captures_in_flight: u32,
    watching: bool,
    waiting: Vec<flume::Sender<()>>,
    shown: bool,
    painted: bool,
    #[cfg(target_os = "windows")]
    hid_icon_list: bool,
    #[cfg(target_os = "macos")]
    covers: Vec<gpui::WindowHandle<IconCover>>,
    #[cfg(target_os = "macos")]
    spaces_observed: bool,
    /// Counts hides, so a hide that finishes after a newer one began does
    /// not let a capture through early.
    #[cfg(target_os = "linux")]
    hides: u64,
}

impl Global for DesktopIcons {}

fn state(cx: &mut App) -> &mut DesktopIcons {
    cx.default_global::<DesktopIcons>()
}

pub fn hidden_by_user(cx: &App) -> bool {
    cx.try_global::<DesktopIcons>()
        .is_some_and(|state| state.by_user)
}

pub fn toggle(cx: &mut App) {
    let hidden = hidden_by_user(cx);
    set_hidden(!hidden, cx);
}

pub fn set_hidden(hidden: bool, cx: &mut App) {
    if !supported() {
        return;
    }
    if state(cx).by_user == hidden {
        return;
    }
    state(cx).by_user = hidden;
    tracing::info!(hidden, "desktop icons toggled");
    apply(cx);
    crate::tray::refresh_desktop_icons(cx);
}

pub fn picker_opened(cx: &mut App) {
    if !hide_while_capturing() {
        return;
    }
    state(cx).for_capture = true;
    apply(cx);
    watch_for_release(cx);
}

pub fn picker_left_screenshot(cx: &mut App) {
    if !cx.has_global::<DesktopIcons>() {
        return;
    }
    let state = state(cx);
    if state.for_capture && state.captures_in_flight == 0 {
        state.for_capture = false;
        apply(cx);
    }
}

pub fn begin_capture(cx: &mut App) -> Option<flume::Receiver<()>> {
    if !hide_while_capturing() {
        return None;
    }
    let state = state(cx);
    state.captures_in_flight += 1;
    state.for_capture = true;
    let pending = (!state.painted).then(|| {
        let (sender, receiver) = flume::bounded(1);
        state.waiting.push(sender);
        receiver
    });
    apply(cx);
    watch_for_release(cx);
    pending
}

pub fn end_capture(cx: &mut App) {
    let state = state(cx);
    state.captures_in_flight = state.captures_in_flight.saturating_sub(1);
    release_if_done(cx);
}

fn release_if_done(cx: &mut App) {
    let picker_open = !cx
        .global::<crate::app_windows::AppWindows>()
        .overlays
        .is_empty();
    let state = state(cx);
    if state.for_capture && state.captures_in_flight == 0 && !picker_open {
        state.for_capture = false;
        apply(cx);
    }
}

fn watch_for_release(cx: &mut App) {
    if std::mem::replace(&mut state(cx).watching, true) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(RELEASE_POLL).await;
            let done = cx.update(|cx| {
                release_if_done(cx);
                let state = state(cx);
                if !state.for_capture {
                    state.watching = false;
                }
                !state.watching
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

fn apply(cx: &mut App) {
    let state = state(cx);
    let want = state.by_user || state.for_capture;
    if want == state.shown {
        return;
    }
    if want {
        show(cx);
    } else {
        hide(cx);
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn mark_painted(cx: &mut App) {
    let state = state(cx);
    if !state.shown {
        return;
    }
    state.painted = true;
    for waiter in state.waiting.drain(..) {
        let _ = waiter.send(());
    }
}

#[cfg(target_os = "windows")]
fn show(cx: &mut App) {
    let hid = windows_listview::set_visible(false);
    if hid {
        write_marker(true);
    }
    let state = state(cx);
    state.hid_icon_list = hid;
    state.shown = true;
    mark_painted(cx);
}

#[cfg(target_os = "windows")]
fn hide(cx: &mut App) {
    let state = state(cx);
    state.shown = false;
    state.painted = false;
    if std::mem::take(&mut state.hid_icon_list) {
        windows_listview::set_visible(true);
        write_marker(false);
    }
}

/// Puts the icons back if a previous run hid them and did not get to. Also
/// arranges for this run to put them back when it quits.
pub fn init(cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        if marker_path().is_file() {
            tracing::info!("showing the desktop icons a previous run left hidden");
            windows_listview::set_visible(true);
            write_marker(false);
        }
        cx.on_app_quit(|cx| {
            let hid = cx
                .try_global::<DesktopIcons>()
                .is_some_and(|state| state.hid_icon_list);
            if hid {
                windows_listview::set_visible(true);
                write_marker(false);
            }
            async {}
        })
        .detach();
    }
    #[cfg(target_os = "linux")]
    {
        linux::start();
        cx.on_app_quit(|cx| {
            let hidden = cx
                .try_global::<DesktopIcons>()
                .is_some_and(|state| state.shown);
            if hidden && let Some(shown) = linux::request(false) {
                // Quitting waits for the icons, as on Windows.
                let _ = shown.recv_timeout(linux::QUIT_TIMEOUT);
            }
            async {}
        })
        .detach();
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = cx;
}

#[cfg(target_os = "windows")]
fn marker_path() -> std::path::PathBuf {
    store::app_data_dir().join("desktop-icons-hidden")
}

#[cfg(target_os = "windows")]
fn write_marker(hidden: bool) {
    let path = marker_path();
    let result = if hidden {
        std::fs::write(&path, b"1")
    } else {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    if let Err(error) = result {
        tracing::warn!("desktop icons marker {}: {error}", path.display());
    }
}

#[cfg(target_os = "windows")]
mod windows_listview {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, IsWindowVisible, SW_HIDE, SW_SHOW, ShowWindow,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// `SHELLDLL_DefView` lives under `Progman`, or under one of the
    /// `WorkerW` windows once the wallpaper has animated.
    fn icon_list() -> Option<HWND> {
        let progman = wide("Progman");
        let worker = wide("WorkerW");
        let defview = wide("SHELLDLL_DefView");
        let listview = wide("SysListView32");
        unsafe {
            let mut view = std::ptr::null_mut();
            let progman_window = FindWindowW(progman.as_ptr(), std::ptr::null());
            if !progman_window.is_null() {
                view = FindWindowExW(
                    progman_window,
                    std::ptr::null_mut(),
                    defview.as_ptr(),
                    std::ptr::null(),
                );
            }
            let mut after = std::ptr::null_mut();
            while view.is_null() {
                after = FindWindowExW(
                    std::ptr::null_mut(),
                    after,
                    worker.as_ptr(),
                    std::ptr::null(),
                );
                if after.is_null() {
                    return None;
                }
                view = FindWindowExW(
                    after,
                    std::ptr::null_mut(),
                    defview.as_ptr(),
                    std::ptr::null(),
                );
            }
            let list = FindWindowExW(
                view,
                std::ptr::null_mut(),
                listview.as_ptr(),
                std::ptr::null(),
            );
            (!list.is_null()).then_some(list)
        }
    }

    pub fn set_visible(visible: bool) -> bool {
        let Some(list) = icon_list() else {
            tracing::warn!("the desktop icon list was not found");
            return false;
        };
        unsafe {
            if (IsWindowVisible(list) != 0) == visible {
                return false;
            }
            ShowWindow(list, if visible { SW_SHOW } else { SW_HIDE });
        }
        true
    }
}

/// On Linux the desktop's own setting turns the icons off, on a thread of
/// their own; a capture waits until they are gone.
#[cfg(target_os = "linux")]
fn show(cx: &mut App) {
    let icons = state(cx);
    icons.shown = true;
    icons.hides += 1;
    let hide = icons.hides;
    let Some(gone) = linux::request(true) else {
        mark_painted(cx);
        return;
    };
    cx.spawn(async move |cx| {
        let _ = gone.recv_async().await;
        cx.update(|cx| {
            if state(cx).hides == hide {
                mark_painted(cx);
            }
        });
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn hide(cx: &mut App) {
    let icons = state(cx);
    icons.shown = false;
    icons.painted = false;
    let _ = linux::request(false);
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn show(_cx: &mut App) {}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn hide(_cx: &mut App) {}

#[cfg(target_os = "macos")]
pub struct IconCover {
    display: scap_targets::DisplayId,
    fill: Option<CoverFill>,
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
enum CoverFill {
    Image(Arc<gpui::RenderImage>),
    Color(u32),
}

#[cfg(target_os = "macos")]
impl gpui::Render for IconCover {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{
            InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _,
            Styled as _, StyledImage as _,
        };

        let (color, image) = match self.fill.clone() {
            Some(CoverFill::Color(color)) => (gpui::rgb(color).into(), None),
            Some(CoverFill::Image(image)) => (gpui::black(), Some(image)),
            None => (gpui::black(), None),
        };
        gpui::div()
            .id("desktop-icon-cover")
            .size_full()
            .bg(color)
            .children(image.map(|image| {
                gpui::img(image)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
            }))
            .on_click(cx.listener(|_, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 && hidden_by_user(cx) {
                    cx.defer(|cx| set_hidden(false, cx));
                }
            }))
            .on_drop(cx.listener(|_, paths: &gpui::ExternalPaths, _, _| {
                let paths = paths.paths().to_vec();
                std::thread::spawn(move || move_to_desktop(&paths));
            }))
    }
}

/// Over the desktop icons and the desktop widgets, under everything else.
/// From macOS 14 the system draws its desktop widgets in windows a little
/// above the icons, so the cover goes one level over the highest of those
/// on screen. Blocking: reads the window list.
#[cfg(target_os = "macos")]
fn cover_level() -> isize {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowLevelForKey(key: i32) -> i32;
    }
    const NORMAL_LEVEL_KEY: i32 = 4;
    const DESKTOP_ICON_LEVEL_KEY: i32 = 18;
    let icons = i64::from(unsafe { CGWindowLevelForKey(DESKTOP_ICON_LEVEL_KEY) });
    let normal = i64::from(unsafe { CGWindowLevelForKey(NORMAL_LEVEL_KEY) });
    level_over_desktop(icons, normal, &widget_levels()) as isize
}

/// One level over the icons, or over the highest widget window between the
/// icons and ordinary windows.
#[cfg(any(target_os = "macos", test))]
fn level_over_desktop(icons: i64, normal: i64, widgets: &[i64]) -> i64 {
    widgets
        .iter()
        .copied()
        .filter(|level| *level > icons && *level + 1 < normal)
        .map(|level| level + 1)
        .fold(icons + 1, i64::max)
}

/// The window levels of the desktop widgets on screen: the windows the
/// system's widget host (Notification Center) shows.
#[cfg(target_os = "macos")]
fn widget_levels() -> Vec<i64> {
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::{CFType, TCFType as _};
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
        static kCGWindowLayer: CFStringRef;
        static kCGWindowOwnerPID: CFStringRef;
    }
    const ON_SCREEN_ONLY: u32 = 1 << 0;

    let list = unsafe {
        let raw = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY, 0);
        if raw.is_null() {
            return Vec::new();
        }
        CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(raw)
    };
    let (layer_key, pid_key) = unsafe {
        (
            CFString::wrap_under_get_rule(kCGWindowLayer),
            CFString::wrap_under_get_rule(kCGWindowOwnerPID),
        )
    };
    let mut hosts = std::collections::HashMap::new();
    list.iter()
        .filter_map(|window| {
            let field = |key: &CFString| window.find(key)?.downcast::<CFNumber>()?.to_i64();
            let layer = field(&layer_key)?;
            let pid = field(&pid_key)?;
            let host = *hosts
                .entry(pid)
                .or_insert_with(|| is_widget_host(pid as libc::pid_t));
            host.then_some(layer)
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn is_widget_host(pid: libc::pid_t) -> bool {
    const WIDGET_HOST: &[u8] =
        b"/System/Library/CoreServices/NotificationCenter.app/Contents/MacOS/NotificationCenter";
    let mut buffer = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    length > 0 && buffer.split(|byte| *byte == 0).next() == Some(WIDGET_HOST)
}

#[cfg(target_os = "macos")]
fn show(cx: &mut App) {
    use gpui::{AppContext as _, WindowBounds, WindowKind, WindowOptions};

    observe_spaces(cx);
    state(cx).shown = true;
    let settings = crate::capture_wallpaper::Settings::load();
    let mut opened = Vec::new();
    for display in scap_targets::Display::list() {
        let Some(bounds) = display.raw_handle().logical_bounds() else {
            continue;
        };
        let id = display.id();
        let handle = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(gpui::Bounds {
                    origin: gpui::point(
                        gpui::px(bounds.position().x() as f32),
                        gpui::px(bounds.position().y() as f32),
                    ),
                    size: gpui::size(
                        gpui::px(bounds.size().width() as f32),
                        gpui::px(bounds.size().height() as f32),
                    ),
                })),
                titlebar: None,
                // A non-activating panel: clicking the desktop leaves the
                // app in front where it is.
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            {
                let id = id.clone();
                move |_, cx| {
                    cx.new(|_| IconCover {
                        display: id,
                        fill: None,
                    })
                }
            },
        );
        match handle {
            Ok(handle) => opened.push((handle, bounds)),
            Err(error) => tracing::error!("opening a desktop icon cover failed: {error:#}"),
        }
    }
    state(cx).covers = opened.iter().map(|(handle, _)| *handle).collect();
    if opened.is_empty() {
        mark_painted(cx);
        return;
    }

    let total = opened.len();
    let placed = std::rc::Rc::new(std::cell::Cell::new(0usize));
    for (handle, bounds) in opened {
        let source = settings.source.clone();
        let placed = placed.clone();
        cx.spawn(async move |cx| {
            let display = handle.update(cx, |view, _, _| view.display.clone()).ok();
            let (fill, level) = cx
                .background_executor()
                .spawn(async move { (cover_fill(&source, display.as_ref()), cover_level()) })
                .await;
            let native = handle
                .update(cx, |view, window, cx| {
                    view.fill = fill;
                    cx.notify();
                    crate::platform::native_window(window)
                })
                .ok()
                .flatten();
            // A cover closed while its picture loaded is not put back.
            let current = cx.update(|cx| state(cx).covers.contains(&handle));
            if current && let Some(native) = native {
                crate::platform::place_overlay_panel(
                    &native,
                    bounds.position().x(),
                    bounds.position().y(),
                    bounds.size().width(),
                    bounds.size().height(),
                    level,
                );
                // A capture waits for the cover to be on screen, which is
                // the second frame after it is shown: the compositor asks for
                // that one once it has displayed the first.
                let drawn = handle
                    .update(cx, |_, window, _| {
                        set_desktop_behavior(window);
                        crate::platform::kick_display_link(window);
                        window.refresh();
                        let (sender, receiver) = flume::bounded::<()>(1);
                        window.on_next_frame(move |window, _| {
                            window.on_next_frame(move |_, _| {
                                let _ = sender.send(());
                            });
                        });
                        receiver
                    })
                    .ok();
                if let Some(drawn) = drawn {
                    let _ = drawn.recv_async().await;
                }
            }
            placed.set(placed.get() + 1);
            if placed.get() == total {
                cx.update(mark_painted);
            }
        })
        .detach();
    }
}

#[cfg(target_os = "macos")]
fn hide(cx: &mut App) {
    let covers = std::mem::take(&mut state(cx).covers);
    state(cx).shown = false;
    state(cx).painted = false;
    for cover in covers {
        cover.update(cx, |_, window, _| window.remove_window()).ok();
    }
}

#[cfg(target_os = "macos")]
fn set_desktop_behavior(window: &gpui::Window) {
    use objc2_app_kit::NSWindowCollectionBehavior;
    if let Some(ns_window) = crate::platform::ns_window(window) {
        #[allow(unused_unsafe)]
        unsafe {
            ns_window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
        }
    }
}

#[cfg(target_os = "macos")]
fn cover_fill(
    source: &crate::capture_wallpaper::Source,
    display: Option<&scap_targets::DisplayId>,
) -> Option<CoverFill> {
    if let crate::capture_wallpaper::Source::Color(color) = source {
        return Some(CoverFill::Color(
            (u32::from(color[0]) << 16) | (u32::from(color[1]) << 8) | u32::from(color[2]),
        ));
    }
    let rgb = crate::capture_wallpaper::image(source, display)?;
    Some(CoverFill::Image(Arc::new(gpui::RenderImage::new(
        smallvec::smallvec![image::Frame::new(bgra_from_rgb(&rgb))],
    ))))
}

#[cfg(any(target_os = "macos", test))]
pub fn bgra_from_rgb(rgb: &image::RgbImage) -> image::RgbaImage {
    let (width, height) = rgb.dimensions();
    let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in rgb.pixels() {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    image::RgbaImage::from_raw(width, height, bgra).unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn observe_spaces(cx: &mut App) {
    use objc2_app_kit::{NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification};
    use objc2_foundation::{NSNotification, NSOperationQueue};

    if std::mem::replace(&mut state(cx).spaces_observed, true) {
        return;
    }
    let (changed, changes) = flume::unbounded::<()>();
    let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
        let _ = changed.send(());
    });
    unsafe {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let observer = center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceActiveSpaceDidChangeNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        );
        std::mem::forget(observer);
    }
    cx.spawn(async move |cx| {
        while changes.recv_async().await.is_ok() {
            let refresh = cx.update(|cx| {
                let settings = crate::capture_wallpaper::Settings::load();
                if !settings.follows_spaces || !state(cx).shown {
                    return Vec::new();
                }
                state(cx)
                    .covers
                    .iter()
                    .map(|handle| (*handle, settings.source.clone()))
                    .collect()
            });
            for (handle, source) in refresh {
                let display = handle.update(cx, |view, _, _| view.display.clone()).ok();
                let fill = cx
                    .background_executor()
                    .spawn(async move { cover_fill(&source, display.as_ref()) })
                    .await;
                if fill.is_some() {
                    handle
                        .update(cx, |view, _, cx| {
                            view.fill = fill;
                            cx.notify();
                        })
                        .ok();
                }
            }
        }
    })
    .detach();
}

pub fn wallpaper_changed(cx: &mut App) {
    #[cfg(target_os = "macos")]
    if state(cx).shown {
        hide(cx);
        show(cx);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

#[cfg(target_os = "macos")]
static DROPS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "macos")]
fn move_to_desktop(paths: &[PathBuf]) {
    let Some(desktop) = dirs_desktop() else {
        tracing::warn!("no Desktop folder for the dropped files");
        return;
    };
    let _one_drop_at_a_time = DROPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for path in paths {
        if path.parent() == Some(desktop.as_path()) {
            continue;
        }
        if let Err(error) = place_in(path, &desktop) {
            tracing::warn!(from = %path.display(), "dropping on the desktop failed: {error}");
        }
    }
}

/// Moves `path` into `folder` under a name nothing else has, like Finder: a
/// move on the same volume, a copy from another. Never replaces a file.
#[cfg(any(target_os = "macos", all(unix, test)))]
fn place_in(path: &Path, folder: &Path) -> std::io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    for _ in 0..1000 {
        let destination = unique_destination(folder, Path::new(name));
        let placed = match rename_exclusive(path, &destination) {
            Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
                copy_exclusive(path, &destination)
            }
            other => other,
        };
        match placed {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            other => return other.map(|()| destination),
        }
    }
    Err(std::io::Error::other("no free name"))
}

#[cfg(target_os = "macos")]
fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(unix, test, not(target_os = "macos")))]
fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

#[cfg(any(target_os = "macos", all(unix, test)))]
fn copy_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(from)?;
    if metadata.file_type().is_symlink() {
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
    }
    if metadata.is_dir() {
        std::fs::create_dir(to)?;
        let copied = (|| -> std::io::Result<()> {
            for entry in std::fs::read_dir(from)? {
                let entry = entry?;
                copy_exclusive(&entry.path(), &to.join(entry.file_name()))?;
            }
            std::fs::set_permissions(to, metadata.permissions())
        })();
        if copied.is_err() {
            // Only `to` was created here, so a half copy never stays behind
            // looking complete.
            let _ = std::fs::remove_dir_all(to);
        }
        return copied;
    }
    let mut source = std::fs::File::open(from)?;
    let mut target = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    let copied = std::io::copy(&mut source, &mut target)
        .and_then(|_| target.set_permissions(metadata.permissions()));
    if copied.is_err() {
        let _ = std::fs::remove_file(to);
    }
    copied
}

#[cfg(target_os = "macos")]
fn dirs_desktop() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Desktop"))
        .filter(|desktop| desktop.is_dir())
}

#[cfg(any(target_os = "macos", test))]
pub fn unique_destination(folder: &Path, name: &Path) -> PathBuf {
    let taken = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    let first = folder.join(name);
    if !taken(&first) {
        return first;
    }
    let stem = name
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = name
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| folder.join(format!("{stem} {n}{extension}")))
        .find(|candidate| !taken(candidate))
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cap-drop-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_drop_never_replaces_a_file_on_the_desktop() {
        let root = scratch("replace");
        let desktop = root.join("Desktop");
        let source = root.join("in");
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(desktop.join("a.txt"), b"kept").unwrap();
        std::fs::write(source.join("a.txt"), b"dropped").unwrap();

        let placed = place_in(&source.join("a.txt"), &desktop).unwrap();
        assert_eq!(placed, desktop.join("a 2.txt"));
        assert_eq!(std::fs::read(desktop.join("a.txt")).unwrap(), b"kept");
        assert_eq!(std::fs::read(&placed).unwrap(), b"dropped");
        assert!(!source.join("a.txt").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copying_a_folder_brings_everything_and_refuses_to_replace() {
        let root = scratch("folder");
        let from = root.join("photos");
        std::fs::create_dir_all(from.join("2026")).unwrap();
        std::fs::write(from.join("2026/one.png"), b"1").unwrap();
        std::fs::write(from.join("cover.png"), b"c").unwrap();

        let to = root.join("copy");
        copy_exclusive(&from, &to).unwrap();
        assert_eq!(std::fs::read(to.join("2026/one.png")).unwrap(), b"1");
        assert_eq!(std::fs::read(to.join("cover.png")).unwrap(), b"c");
        assert!(from.join("cover.png").exists());

        let error = copy_exclusive(&from, &to).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn folder_copies_keep_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("modes");
        let from = root.join("private");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o700)).unwrap();
        let to = root.join("copy");
        copy_exclusive(&from, &to).unwrap();
        let mode = std::fs::metadata(&to).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_counts_as_taken() {
        let root = scratch("dangling");
        std::os::unix::fs::symlink(root.join("gone"), root.join("a.png")).unwrap();
        assert_eq!(
            unique_destination(&root, Path::new("a.png")),
            root.join("a 2.png")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hiding_while_capturing_is_off_unless_turned_on() {
        let section = serde_json::Map::new();
        assert!(
            !section
                .get(WHILE_CAPTURING_KEY)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        );
    }

    #[test]
    fn dropped_names_never_overwrite() {
        let folder = std::env::temp_dir().join(format!("cap-desktop-drop-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(
            unique_destination(&folder, Path::new("a.png")),
            folder.join("a.png")
        );
        std::fs::write(folder.join("a.png"), b"x").unwrap();
        assert_eq!(
            unique_destination(&folder, Path::new("a.png")),
            folder.join("a 2.png")
        );
        std::fs::write(folder.join("a 2.png"), b"x").unwrap();
        assert_eq!(
            unique_destination(&folder, Path::new("a.png")),
            folder.join("a 3.png")
        );
        std::fs::create_dir_all(folder.join("notes")).unwrap();
        assert_eq!(
            unique_destination(&folder, Path::new("notes")),
            folder.join("notes 2")
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Measured on macOS 26: icons at -2147483603, widgets at -2147483601.
    #[test]
    fn the_cover_goes_over_the_widgets_and_under_windows() {
        let (icons, normal) = (-2_147_483_603, 0);
        assert_eq!(level_over_desktop(icons, normal, &[]), icons + 1);
        assert_eq!(
            level_over_desktop(icons, normal, &[-2_147_483_601, -2_147_483_601]),
            -2_147_483_600
        );
        assert_eq!(
            level_over_desktop(icons, normal, &[icons - 5, 21, -1]),
            icons + 1
        );
    }

    #[test]
    fn bgra_swaps_red_and_blue_and_is_opaque() {
        let rgb = image::RgbImage::from_pixel(2, 1, image::Rgb([10, 20, 30]));
        let bgra = bgra_from_rgb(&rgb);
        assert_eq!(bgra.get_pixel(1, 0).0, [30, 20, 10, 255]);
    }
}
