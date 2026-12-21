use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    str::FromStr,
    sync::{Arc, Mutex},
};

use cidre::{arc, ns, sc};
use cocoa::appkit::NSScreen;
use core_foundation::{array::CFArray, base::FromVoid, number::CFNumber, string::CFString};
use core_graphics::{
    display::{
        CFDictionary, CGDirectDisplayID, CGDisplay, CGDisplayBounds, CGDisplayCopyDisplayMode,
        CGRect, kCGWindowListOptionIncludingWindow,
    },
    window::{
        CGWindowID, kCGNullWindowID, kCGWindowBounds, kCGWindowLayer,
        kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly, kCGWindowName,
        kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
    },
};

use crate::NotchGeometry;
use crate::bounds::{LogicalBounds, LogicalPosition, LogicalSize, PhysicalSize};

#[derive(Clone, Copy)]
pub struct DisplayImpl(CGDisplay);

impl DisplayImpl {
    pub fn primary() -> Self {
        Self(CGDisplay::main())
    }

    pub fn list() -> Vec<Self> {
        let active_displays: Vec<_> = CGDisplay::active_displays().into_iter().flatten().collect();

        if active_displays.is_empty() {
            return vec![Self(CGDisplay::main())];
        }

        active_displays
            .into_iter()
            .map(|v| Self(CGDisplay::new(v)))
            .collect()
    }

    pub fn inner(&self) -> CGDisplay {
        self.0
    }

    pub fn raw_id(&self) -> DisplayIdImpl {
        DisplayIdImpl(self.0.id)
    }

    pub fn from_id(id: String) -> Option<Self> {
        let parsed_id = id.parse::<u32>().ok()?;
        Self::list().into_iter().find(|d| d.0.id == parsed_id)
    }

    pub fn logical_size(&self) -> Option<LogicalSize> {
        let rect = unsafe { CGDisplayBounds(self.0.id) };

        Some(LogicalSize {
            width: rect.size.width,
            height: rect.size.height,
        })
    }

    pub fn logical_position(&self) -> LogicalPosition {
        let rect = unsafe { CGDisplayBounds(self.0.id) };

        LogicalPosition {
            x: rect.origin.x,
            y: rect.origin.y,
        }
    }

    pub fn logical_bounds(&self) -> Option<LogicalBounds> {
        Some(LogicalBounds {
            position: self.logical_position(),
            size: self.logical_size()?,
        })
    }

    pub fn get_containing_cursor() -> Option<Self> {
        let cursor = get_cursor_position()?;

        Self::list().into_iter().find(|display| {
            let Some(logical_size) = display.logical_size() else {
                return false;
            };

            let bounds = LogicalBounds {
                position: display.logical_position(),
                size: logical_size,
            };
            bounds.contains_point(cursor)
        })
    }

    pub fn physical_size(&self) -> Option<PhysicalSize> {
        let mode = unsafe { CGDisplayCopyDisplayMode(self.0.id) };
        if mode.is_null() {
            return None;
        }

        let width = unsafe { core_graphics::display::CGDisplayModeGetPixelWidth(mode) };
        let height = unsafe { core_graphics::display::CGDisplayModeGetPixelHeight(mode) };

        unsafe { core_graphics::display::CGDisplayModeRelease(mode) };

        Some(PhysicalSize {
            width: width as f64,
            height: height as f64,
        })
    }

    pub fn scale(&self) -> Option<f64> {
        // ar pool: reached from pool-less tokio threads on a polling cadence
        // (display lists, cursor info); drains the NSScreen temporaries.
        objc::rc::autoreleasepool(|| {
            Some(unsafe { NSScreen::backingScaleFactor(self.as_ns_screen()?) })
        })
    }

    pub fn refresh_rate(&self) -> f64 {
        let mode = unsafe { CGDisplayCopyDisplayMode(self.0.id) };
        if mode.is_null() {
            return 0.0;
        }

        let refresh_rate = unsafe { core_graphics::display::CGDisplayModeGetRefreshRate(mode) };

        unsafe { core_graphics::display::CGDisplayModeRelease(mode) };

        refresh_rate
    }

    pub fn name(&self) -> Option<String> {
        use cocoa::base::id;
        use cocoa::foundation::NSString;
        use objc::{msg_send, *};
        use std::ffi::CStr;

        objc::rc::autoreleasepool(|| {
            unsafe {
                if let Some(ns_screen) = self.as_ns_screen() {
                    let name: id = msg_send![ns_screen, localizedName];
                    if !name.is_null() {
                        let name = CStr::from_ptr(NSString::UTF8String(name))
                            .to_string_lossy()
                            .to_string();
                        return Some(name);
                    }
                }
            }

            None
        })
    }

    pub fn notch(&self) -> Option<NotchGeometry> {
        use cocoa::appkit::NSScreen;
        use cocoa::foundation::NSRect;
        use objc::runtime::YES;
        use objc::{msg_send, *};

        objc::rc::autoreleasepool(|| unsafe {
            let screen = self.as_ns_screen()?;

            let responds: runtime::BOOL =
                msg_send![screen, respondsToSelector: sel!(auxiliaryTopLeftArea)];
            if responds != YES {
                return None;
            }

            let frame = NSScreen::frame(screen);
            if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
                return None;
            }

            let left: NSRect = msg_send![screen, auxiliaryTopLeftArea];
            let right: NSRect = msg_send![screen, auxiliaryTopRightArea];

            // Both auxiliary rects are NSZeroRect on displays with no camera
            // housing, which makes `height` zero and rejects them below.
            let width = frame.size.width - left.size.width - right.size.width;
            let height = left.size.height;
            if width <= 0.0 || height <= 0.0 {
                return None;
            }

            Some(NotchGeometry {
                x: left.size.width / frame.size.width,
                width: width / frame.size.width,
                height: height / frame.size.height,
            })
        })
    }

    fn as_ns_screen(&self) -> Option<*mut objc::runtime::Object> {
        use cocoa::appkit::NSScreen;
        use cocoa::base::{id, nil};
        use cocoa::foundation::{NSArray, NSDictionary, NSString};
        use objc::{msg_send, *};

        unsafe {
            let screens = NSScreen::screens(nil);
            let screen_count = NSArray::count(screens);
            // init_str returns a +1 NSString; without the explicit release it
            // leaked one key string per screen on every lookup.
            let screen_number_key = NSString::alloc(nil).init_str("NSScreenNumber");

            let mut found = None;
            for i in 0..screen_count {
                let screen: *mut objc::runtime::Object = screens.objectAtIndex(i);

                let device_description = NSScreen::deviceDescription(screen);
                let num = NSDictionary::valueForKey_(device_description, screen_number_key) as id;

                let num_value: u32 = msg_send![num, unsignedIntValue];

                if num_value == self.0.id {
                    found = Some(screen);
                    break;
                }
            }

            let _: () = msg_send![screen_number_key, release];
            found
        }
    }
}

impl DisplayImpl {
    pub fn as_sc(&self, content: arc::R<sc::ShareableContent>) -> Option<arc::R<sc::Display>> {
        content
            .displays()
            .iter()
            .find(|display| display.display_id().0 == self.0.id)
            .map(|display| display.retained())
    }

    pub fn as_content_filter(
        &self,
        content: arc::R<sc::ShareableContent>,
    ) -> Option<arc::R<sc::ContentFilter>> {
        self.as_content_filter_excluding_windows(content, vec![])
    }

    pub fn as_content_filter_excluding_windows(
        &self,
        content: arc::R<sc::ShareableContent>,
        windows: Vec<arc::R<sc::Window>>,
    ) -> Option<arc::R<sc::ContentFilter>> {
        let display = content
            .displays()
            .iter()
            .find(|display| display.display_id().0 == self.0.id)
            .map(|display| display.retained())?;

        Some(sc::ContentFilter::with_display_excluding_windows(
            display.as_ref(),
            &ns::Array::from_slice_retained(&windows),
        ))
    }
}

fn get_cursor_position() -> Option<LogicalPosition> {
    let event_source = core_graphics::event_source::CGEventSource::new(
        core_graphics::event_source::CGEventSourceStateID::CombinedSessionState,
    )
    .ok()?;

    let event = core_graphics::event::CGEvent::new(event_source).ok()?;
    let location = event.location();

    Some(LogicalPosition {
        x: location.x,
        y: location.y,
    })
}

fn copy_on_screen_windows() -> Option<CFArray<*const c_void>> {
    core_graphics::window::copy_window_info(
        kCGWindowListExcludeDesktopElements | kCGWindowListOptionOnScreenOnly,
        kCGNullWindowID,
    )
}

fn cg_rect_to_logical_bounds(rect: CGRect) -> LogicalBounds {
    LogicalBounds {
        position: LogicalPosition {
            x: rect.origin.x,
            y: rect.origin.y,
        },
        size: LogicalSize {
            width: rect.size.width,
            height: rect.size.height,
        },
    }
}

fn display_relative_logical_bounds(
    window_bounds: LogicalBounds,
    display_bounds: LogicalBounds,
) -> LogicalBounds {
    LogicalBounds::new(
        LogicalPosition::new(
            window_bounds.position().x() - display_bounds.position().x(),
            window_bounds.position().y() - display_bounds.position().y(),
        ),
        window_bounds.size(),
    )
}

fn window_dict_id(window_dict: &CFDictionary<CFString, *const c_void>) -> Option<CGWindowID> {
    unsafe {
        window_dict
            .find(kCGWindowNumber)
            .and_then(|v| CFNumber::from_void(*v).to_i64().map(|v| v as u32))
    }
}

fn window_dict_level(window_dict: &CFDictionary<CFString, *const c_void>) -> Option<i32> {
    unsafe {
        window_dict
            .find(kCGWindowLayer)
            .and_then(|v| CFNumber::from_void(*v).to_i32())
    }
}

fn window_dict_owner_name(window_dict: &CFDictionary<CFString, *const c_void>) -> Option<String> {
    unsafe {
        window_dict
            .find(kCGWindowOwnerName)
            .map(|v| CFString::from_void(*v).to_string())
    }
}

fn window_dict_owner_pid(window_dict: &CFDictionary<CFString, *const c_void>) -> Option<i32> {
    unsafe {
        window_dict
            .find(kCGWindowOwnerPID)
            .and_then(|v| CFNumber::from_void(*v).to_i32())
    }
}

fn window_dict_name(window_dict: &CFDictionary<CFString, *const c_void>) -> Option<String> {
    unsafe {
        window_dict
            .find(kCGWindowName)
            .map(|v| CFString::from_void(*v).to_string())
    }
}

fn window_dict_cg_bounds(window_dict: &CFDictionary<CFString, *const c_void>) -> Option<CGRect> {
    unsafe {
        window_dict
            .find(kCGWindowBounds)
            .and_then(|v| CGRect::from_dict_representation(&CFDictionary::from_void(*v)))
    }
}

#[derive(Clone, Copy)]
struct MacosDisplayInfo {
    display: DisplayImpl,
    cg_bounds: CGRect,
    logical_bounds: LogicalBounds,
    refresh_rate: f64,
}

fn active_display_infos(include_refresh_rate: bool) -> Vec<MacosDisplayInfo> {
    let Ok(active_displays) = CGDisplay::active_displays() else {
        return Vec::new();
    };
    active_displays
        .into_iter()
        .map(|id| {
            let cg_display = CGDisplay::new(id);
            let cg_bounds = cg_display.bounds();
            let display = DisplayImpl(cg_display);
            let refresh_rate = if include_refresh_rate {
                display.refresh_rate()
            } else {
                0.0
            };
            MacosDisplayInfo {
                display,
                cg_bounds,
                logical_bounds: cg_rect_to_logical_bounds(cg_bounds),
                refresh_rate,
            }
        })
        .collect()
}

fn resolve_display_geometry(
    window_rect: Option<CGRect>,
    displays: &[MacosDisplayInfo],
) -> (Option<DisplayImpl>, Option<LogicalBounds>, Option<f64>) {
    let Some(rect) = window_rect else {
        return (None, None, None);
    };
    let Some(display) = displays
        .iter()
        .find(|display| rect.is_intersects(&display.cg_bounds))
    else {
        return (None, None, None);
    };
    let window_bounds = cg_rect_to_logical_bounds(rect);
    let relative = display_relative_logical_bounds(window_bounds, display.logical_bounds);
    (
        Some(display.display),
        Some(relative),
        Some(display.refresh_rate),
    )
}

struct RetainedRunningApp(*mut objc::runtime::Object);

// NSRunningApplication property access is thread-safe and Objective-C retain/release are atomic.
unsafe impl Send for RetainedRunningApp {}
unsafe impl Sync for RetainedRunningApp {}

impl RetainedRunningApp {
    unsafe fn retain(app: *mut objc::runtime::Object) -> Option<Self> {
        use objc::{msg_send, sel, sel_impl};

        if app.is_null() {
            return None;
        }
        let retained: *mut objc::runtime::Object = unsafe { msg_send![app, retain] };
        (!retained.is_null()).then_some(Self(retained))
    }

    fn as_ptr(&self) -> *mut objc::runtime::Object {
        self.0
    }
}

impl Drop for RetainedRunningApp {
    fn drop(&mut self) {
        use objc::{msg_send, sel, sel_impl};

        unsafe {
            let _: () = msg_send![self.0, release];
        }
    }
}

enum IconSource {
    RunningApp(RetainedRunningApp),
    #[cfg(test)]
    Custom(Box<dyn FnOnce() -> Option<Vec<u8>> + Send>),
}

enum LazyAppIcon {
    Unloaded(IconSource),
    Loaded(Option<Arc<[u8]>>),
}

impl LazyAppIcon {
    fn from_running_app(app: RetainedRunningApp) -> Self {
        Self::Unloaded(IconSource::RunningApp(app))
    }

    fn get_or_encode(&mut self) -> Option<Arc<[u8]>> {
        if let Self::Loaded(cached) = self {
            return cached.clone();
        }
        let encoded = match std::mem::replace(self, Self::Loaded(None)) {
            Self::Unloaded(IconSource::RunningApp(app)) => {
                objc::rc::autoreleasepool(|| unsafe { encode_running_app_icon_png(app.as_ptr()) })
                    .map(Arc::<[u8]>::from)
            }
            #[cfg(test)]
            Self::Unloaded(IconSource::Custom(loader)) => loader().map(Arc::<[u8]>::from),
            Self::Loaded(cached) => cached,
        };
        *self = Self::Loaded(encoded.clone());
        encoded
    }
}

unsafe fn nsstring_to_rust(value: cocoa::base::id) -> Option<String> {
    use cocoa::foundation::NSString;

    if value.is_null() {
        return None;
    }
    let cstr = unsafe { NSString::UTF8String(value) };
    if cstr.is_null() {
        return None;
    }
    Some(
        unsafe { std::ffi::CStr::from_ptr(cstr) }
            .to_string_lossy()
            .into_owned(),
    )
}

unsafe fn running_app_bundle_identifier(app: cocoa::base::id) -> Option<String> {
    use cocoa::base::id;
    use objc::{msg_send, sel, sel_impl};

    let value: id = unsafe { msg_send![app, bundleIdentifier] };
    unsafe { nsstring_to_rust(value) }
}

unsafe fn running_app_localized_name(app: cocoa::base::id) -> Option<String> {
    use cocoa::base::id;
    use objc::{msg_send, sel, sel_impl};

    let value: id = unsafe { msg_send![app, localizedName] };
    unsafe { nsstring_to_rust(value) }
}

unsafe fn running_app_is_accessory(app: cocoa::base::id) -> bool {
    use cocoa::appkit::{NSApplicationActivationPolicy, NSApplicationActivationPolicyAccessory};
    use objc::{msg_send, sel, sel_impl};

    let activation_policy: NSApplicationActivationPolicy =
        unsafe { msg_send![app, activationPolicy] };
    activation_policy == NSApplicationActivationPolicyAccessory
}

unsafe fn encode_running_app_icon_png(app: cocoa::base::id) -> Option<Vec<u8>> {
    use cocoa::base::{id, nil};
    use cocoa::foundation::{NSPoint, NSRect, NSSize};
    use objc::{class, msg_send, sel, sel_impl};

    let icon: id = unsafe { msg_send![app, icon] };
    if icon.is_null() {
        return None;
    }

    let mut bounds = NSRect::new(NSPoint::new(0., 0.), NSSize::new(128., 128.));
    let image: *mut c_void = unsafe {
        msg_send![
            icon,
            CGImageForProposedRect: &mut bounds
            context: nil
            hints: nil
        ]
    };
    if image.is_null() {
        return None;
    }

    let bitmap_rep: id = unsafe { msg_send![class!(NSBitmapImageRep), alloc] };
    let bitmap_rep: id = unsafe { msg_send![bitmap_rep, initWithCGImage: image] };
    if bitmap_rep.is_null() {
        return None;
    }
    let bitmap_rep: id = unsafe { msg_send![bitmap_rep, autorelease] };

    let png_data: id = unsafe {
        msg_send![
            bitmap_rep,
            representationUsingType: 4u64
            properties: nil
        ]
    };
    if png_data.is_null() {
        return None;
    }

    let length: usize = unsafe { msg_send![png_data, length] };
    let bytes_ptr: *const u8 = unsafe { msg_send![png_data, bytes] };

    if bytes_ptr.is_null() || length == 0 {
        return None;
    }

    Some(unsafe { std::slice::from_raw_parts(bytes_ptr, length) }.to_vec())
}

struct RunningAppMetadata {
    bundle_identifier: Option<String>,
    is_accessory_application: bool,
    icon: Option<Arc<Mutex<LazyAppIcon>>>,
}

impl RunningAppMetadata {
    unsafe fn from_running_app(app: cocoa::base::id) -> Self {
        let bundle_identifier = unsafe { running_app_bundle_identifier(app) };
        let is_accessory_application = unsafe { running_app_is_accessory(app) };
        let icon = unsafe { RetainedRunningApp::retain(app) }
            .map(|retained| Arc::new(Mutex::new(LazyAppIcon::from_running_app(retained))));
        Self {
            bundle_identifier,
            is_accessory_application,
            icon,
        }
    }
}

struct RawCgWindow {
    id: CGWindowID,
    level: Option<i32>,
    owner_pid: Option<i32>,
    owner_name: Option<String>,
    name: Option<String>,
    cg_bounds: Option<CGRect>,
}

#[derive(Clone)]
pub struct MacosWindowGeometrySnapshot {
    pub window: crate::Window,
    pub level: Option<i32>,
    pub owner_pid: Option<i32>,
    pub owner_name: Option<String>,
    pub logical_bounds: Option<LogicalBounds>,
    pub display: Option<DisplayImpl>,
    pub display_relative_logical_bounds: Option<LogicalBounds>,
}

impl MacosWindowGeometrySnapshot {
    pub fn display_id(&self) -> Option<crate::DisplayId> {
        self.display
            .map(|display| crate::DisplayId(display.raw_id()))
    }
}

#[derive(Clone)]
pub struct MacosWindowSnapshot {
    pub window: crate::Window,
    pub level: Option<i32>,
    pub owner_pid: Option<i32>,
    pub owner_name: Option<String>,
    pub name: Option<String>,
    pub bundle_identifier: Option<String>,
    pub is_accessory_application: bool,
    pub logical_bounds: Option<LogicalBounds>,
    pub display: Option<DisplayImpl>,
    pub display_relative_logical_bounds: Option<LogicalBounds>,
    pub refresh_rate: Option<f64>,
    icon: Option<Arc<Mutex<LazyAppIcon>>>,
}

impl MacosWindowSnapshot {
    pub fn logical_size(&self) -> Option<LogicalSize> {
        self.logical_bounds.map(|bounds| bounds.size())
    }

    pub fn display_id(&self) -> Option<crate::DisplayId> {
        self.display
            .map(|display| crate::DisplayId(display.raw_id()))
    }

    pub fn app_icon_arc(&self) -> Option<Arc<[u8]>> {
        let icon = self.icon.as_ref()?;
        icon.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_encode()
    }

    pub fn app_icon(&self) -> Option<Vec<u8>> {
        self.app_icon_arc().map(|bytes| bytes.to_vec())
    }
}

#[derive(Clone, Copy)]
pub struct WindowImpl(CGWindowID);

impl WindowImpl {
    pub fn list() -> Vec<Self> {
        let Some(windows) = copy_on_screen_windows() else {
            return vec![];
        };

        let mut ret = Vec::with_capacity(windows.len() as usize);

        for window in windows.iter() {
            let window_dict =
                unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };

            let Some(number) = window_dict_id(&window_dict) else {
                continue;
            };

            ret.push(WindowImpl(number));
        }

        ret
    }

    pub fn list_macos_geometry_snapshots() -> Vec<MacosWindowGeometrySnapshot> {
        let Some(windows) = copy_on_screen_windows() else {
            return Vec::new();
        };
        let displays = active_display_infos(false);
        let mut snapshots = Vec::with_capacity(windows.len() as usize);

        for window in windows.iter() {
            let window_dict =
                unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };

            let Some(id) = window_dict_id(&window_dict) else {
                continue;
            };

            let cg_bounds = window_dict_cg_bounds(&window_dict);
            let logical_bounds = cg_bounds.map(cg_rect_to_logical_bounds);
            let (display, display_relative_logical_bounds, _) =
                resolve_display_geometry(cg_bounds, &displays);

            snapshots.push(MacosWindowGeometrySnapshot {
                window: crate::Window(WindowImpl(id)),
                level: window_dict_level(&window_dict),
                owner_pid: window_dict_owner_pid(&window_dict),
                owner_name: window_dict_owner_name(&window_dict),
                logical_bounds,
                display,
                display_relative_logical_bounds,
            });
        }

        snapshots
    }

    pub fn list_macos_snapshots() -> Vec<MacosWindowSnapshot> {
        let Some(windows) = copy_on_screen_windows() else {
            return Vec::new();
        };
        let displays = active_display_infos(true);

        let mut raw_windows = Vec::with_capacity(windows.len() as usize);
        let mut needed_pids = HashSet::new();

        for window in windows.iter() {
            let window_dict =
                unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };

            let Some(id) = window_dict_id(&window_dict) else {
                continue;
            };

            let owner_pid = window_dict_owner_pid(&window_dict);
            if let Some(pid) = owner_pid {
                needed_pids.insert(pid);
            }

            raw_windows.push(RawCgWindow {
                id,
                level: window_dict_level(&window_dict),
                owner_pid,
                owner_name: window_dict_owner_name(&window_dict),
                name: window_dict_name(&window_dict),
                cg_bounds: window_dict_cg_bounds(&window_dict),
            });
        }

        let (apps_by_pid, fallback_icons_by_name) = objc::rc::autoreleasepool(|| unsafe {
            use cocoa::base::id;
            use cocoa::foundation::NSArray;
            use objc::{class, msg_send, sel, sel_impl};

            let mut apps_by_pid = HashMap::with_capacity(needed_pids.len());
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let running_apps: id = if workspace.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![workspace, runningApplications]
            };
            let app_count = if running_apps.is_null() {
                0
            } else {
                NSArray::count(running_apps)
            };

            for i in 0..app_count {
                let app: id = running_apps.objectAtIndex(i);
                if app.is_null() {
                    continue;
                }
                let pid: i32 = msg_send![app, processIdentifier];
                if needed_pids.contains(&pid) && !apps_by_pid.contains_key(&pid) {
                    apps_by_pid.insert(pid, RunningAppMetadata::from_running_app(app));
                    if apps_by_pid.len() == needed_pids.len() {
                        break;
                    }
                }
            }

            // NSWorkspace.runningApplications can lag or omit live helper/restarted
            // processes that NSRunningApplication(processIdentifier:) resolves directly.
            for &pid in &needed_pids {
                if apps_by_pid.contains_key(&pid) {
                    continue;
                }
                let app: id = msg_send![
                    class!(NSRunningApplication),
                    runningApplicationWithProcessIdentifier: pid
                ];
                if !app.is_null() {
                    apps_by_pid.insert(pid, RunningAppMetadata::from_running_app(app));
                }
            }

            let missing_names: HashSet<&str> = raw_windows
                .iter()
                .filter(|raw| {
                    raw.owner_pid
                        .and_then(|pid| apps_by_pid.get(&pid))
                        .is_none()
                })
                .filter_map(|raw| raw.owner_name.as_deref())
                .filter(|name| *name != "Window Server")
                .collect();

            let mut fallback_icons_by_name = HashMap::new();
            if !missing_names.is_empty() && !running_apps.is_null() {
                for i in 0..app_count {
                    let app: id = running_apps.objectAtIndex(i);
                    if app.is_null() {
                        continue;
                    }
                    let Some(localized_name) = running_app_localized_name(app) else {
                        continue;
                    };
                    if missing_names.contains(localized_name.as_str())
                        && !fallback_icons_by_name.contains_key(&localized_name)
                        && let Some(retained) = RetainedRunningApp::retain(app)
                    {
                        fallback_icons_by_name.insert(
                            localized_name,
                            Arc::new(Mutex::new(LazyAppIcon::from_running_app(retained))),
                        );
                        if fallback_icons_by_name.len() == missing_names.len() {
                            break;
                        }
                    }
                }
            }

            (apps_by_pid, fallback_icons_by_name)
        });

        raw_windows
            .into_iter()
            .map(|raw| {
                let app = raw.owner_pid.and_then(|pid| apps_by_pid.get(&pid));
                let bundle_identifier = app.and_then(|app| app.bundle_identifier.clone());
                let is_accessory_application = app.is_some_and(|app| app.is_accessory_application);
                let icon = app.and_then(|app| app.icon.clone()).or_else(|| {
                    raw.owner_name
                        .as_deref()
                        .and_then(|name| fallback_icons_by_name.get(name).cloned())
                });
                let logical_bounds = raw.cg_bounds.map(cg_rect_to_logical_bounds);
                let (display, display_relative_logical_bounds, refresh_rate) =
                    resolve_display_geometry(raw.cg_bounds, &displays);

                MacosWindowSnapshot {
                    window: crate::Window(WindowImpl(raw.id)),
                    level: raw.level,
                    owner_pid: raw.owner_pid,
                    owner_name: raw.owner_name,
                    name: raw.name,
                    bundle_identifier,
                    is_accessory_application,
                    logical_bounds,
                    display,
                    display_relative_logical_bounds,
                    refresh_rate,
                    icon,
                }
            })
            .collect()
    }

    pub fn list_containing_cursor() -> Vec<Self> {
        let Some(cursor) = get_cursor_position() else {
            return vec![];
        };

        let Some(windows) = copy_on_screen_windows() else {
            return vec![];
        };

        let mut ret = Vec::new();
        for window in windows.iter() {
            let window_dict =
                unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };
            let Some(number) = window_dict_id(&window_dict) else {
                continue;
            };
            let Some(rect) = window_dict_cg_bounds(&window_dict) else {
                continue;
            };
            if cg_rect_to_logical_bounds(rect).contains_point(cursor) {
                ret.push(WindowImpl(number));
            }
        }
        ret
    }

    pub fn get_topmost_at_cursor() -> Option<Self> {
        Self::topmost_at_cursor_filtered(None)
    }

    pub fn topmost_window_at_cursor_excluding_pid(excluded_pid: i32) -> Option<crate::Window> {
        Self::topmost_at_cursor_filtered(Some(excluded_pid)).map(crate::Window)
    }

    fn topmost_at_cursor_filtered(excluded_pid: Option<i32>) -> Option<Self> {
        let cursor = get_cursor_position()?;
        let windows = copy_on_screen_windows()?;
        let mut best: Option<(CGWindowID, i32)> = None;

        for window in windows.iter() {
            let window_dict =
                unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };
            let Some(number) = window_dict_id(&window_dict) else {
                continue;
            };
            let Some(level) = window_dict_level(&window_dict) else {
                continue;
            };
            if level > 5 || best.is_some_and(|(_, best_level)| level <= best_level) {
                continue;
            }
            if excluded_pid.is_some() && window_dict_owner_pid(&window_dict) == excluded_pid {
                continue;
            }
            let Some(rect) = window_dict_cg_bounds(&window_dict) else {
                continue;
            };
            if !cg_rect_to_logical_bounds(rect).contains_point(cursor) {
                continue;
            }
            best = Some((number, level));
            if level == 5 {
                break;
            }
        }

        best.map(|(number, _)| Self(number))
    }

    /// The window `id`, without enumerating every window. Whether it still
    /// exists shows in what its getters return.
    pub fn from_id_direct(id: &WindowIdImpl) -> Option<Self> {
        Some(Self(id.0))
    }

    pub fn id(&self) -> WindowIdImpl {
        WindowIdImpl(self.0)
    }

    pub fn level(&self) -> Option<i32> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        window_dict_level(&window_dict)
    }

    pub fn owner_name(&self) -> Option<String> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        window_dict_owner_name(&window_dict)
    }

    pub fn owner_pid(&self) -> Option<i32> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        window_dict_owner_pid(&window_dict)
    }

    pub fn bundle_identifier(&self) -> Option<String> {
        let pid = self.owner_pid()?;

        objc::rc::autoreleasepool(|| unsafe {
            use cocoa::base::id;
            use objc::{class, msg_send, sel, sel_impl};

            let app: id = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            let app = (!app.is_null()).then_some(app)?;

            running_app_bundle_identifier(app)
        })
    }

    pub fn is_accessory_application(&self) -> bool {
        let Some(pid) = self.owner_pid() else {
            return false;
        };

        objc::rc::autoreleasepool(|| unsafe {
            use cocoa::base::id;
            use objc::{class, msg_send, sel, sel_impl};

            let app: id = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            if app.is_null() {
                return false;
            }

            running_app_is_accessory(app)
        })
    }

    pub fn name(&self) -> Option<String> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        window_dict_name(&window_dict)
    }

    pub fn logical_bounds(&self) -> Option<LogicalBounds> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        window_dict_cg_bounds(&window_dict).map(cg_rect_to_logical_bounds)
    }

    pub fn logical_size(&self) -> Option<LogicalSize> {
        Some(self.logical_bounds()?.size())
    }

    pub fn physical_size(&self) -> Option<PhysicalSize> {
        let logical_bounds = self.logical_bounds()?;
        let display = self.display()?;

        let scale = display.physical_size()?.width() / display.logical_size()?.width();

        Some(PhysicalSize {
            width: logical_bounds.size().width() * scale,
            height: logical_bounds.size().height() * scale,
        })
    }

    pub fn app_icon(&self) -> Option<Vec<u8>> {
        use cocoa::base::id;
        use cocoa::foundation::NSArray;
        use objc::{class, msg_send, sel, sel_impl};

        let owner_name = self.owner_name()?;

        objc::rc::autoreleasepool(|| unsafe {
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return None;
            }
            let running_apps: id = msg_send![workspace, runningApplications];
            if running_apps.is_null() {
                return None;
            }
            let app_count = NSArray::count(running_apps);

            (0..app_count).find_map(|i| {
                let app: id = running_apps.objectAtIndex(i);
                if app.is_null() {
                    return None;
                }
                let name = running_app_localized_name(app)?;
                if name != owner_name {
                    return None;
                }
                encode_running_app_icon_png(app)
            })
        })
    }

    pub fn as_sc(&self, content: arc::R<sc::ShareableContent>) -> Option<arc::R<sc::Window>> {
        content
            .windows()
            .iter()
            .find(|window| window.id() == self.0)
            .map(|window| window.retained())
    }

    pub fn display(&self) -> Option<DisplayImpl> {
        let descriptions = core_graphics::window::create_description_from_array(
            CFArray::from_copyable(&[self.0]),
        )?;

        let window_bounds = CGRect::from_dict_representation(
            &descriptions
                .get(0)?
                .get(unsafe { kCGWindowBounds })
                .downcast::<CFDictionary>()?,
        )?;

        for id in CGDisplay::active_displays().ok()? {
            let display = CGDisplay::new(id);
            if window_bounds.is_intersects(&display.bounds()) {
                return Some(DisplayImpl(display));
            }
        }

        None
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct DisplayIdImpl(CGDirectDisplayID);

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
pub struct WindowIdImpl(CGWindowID);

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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use core_graphics::geometry::{CGPoint, CGSize};

    use super::*;

    fn cg_rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
        CGRect::new(&CGPoint::new(x, y), &CGSize::new(width, height))
    }

    fn fake_display(id: u32, rect: CGRect, refresh_rate: f64) -> MacosDisplayInfo {
        MacosDisplayInfo {
            display: DisplayImpl(CGDisplay::new(id)),
            cg_bounds: rect,
            logical_bounds: cg_rect_to_logical_bounds(rect),
            refresh_rate,
        }
    }

    fn bounds_tuple(bounds: Option<LogicalBounds>) -> Option<(f64, f64, f64, f64)> {
        bounds.map(|b| {
            (
                b.position().x(),
                b.position().y(),
                b.size().width(),
                b.size().height(),
            )
        })
    }

    #[test]
    fn display_assignment_and_relative_bounds_match_cg_intersection() {
        let displays = vec![
            fake_display(10, cg_rect(0.0, 0.0, 1440.0, 900.0), 120.0),
            fake_display(20, cg_rect(-1920.0, 0.0, 1920.0, 1080.0), 60.0),
            fake_display(30, cg_rect(1440.0, 100.0, 2560.0, 1440.0), 144.0),
        ];

        let (display, rel, hz) =
            resolve_display_geometry(Some(cg_rect(100.0, 50.0, 800.0, 600.0)), &displays);
        assert_eq!(display.map(|d| d.raw_id()), Some(DisplayIdImpl(10)));
        assert_eq!(bounds_tuple(rel), Some((100.0, 50.0, 800.0, 600.0)));
        assert_eq!(hz, Some(120.0));

        let (display, rel, hz) =
            resolve_display_geometry(Some(cg_rect(-1800.0, 120.0, 900.0, 700.0)), &displays);
        assert_eq!(display.map(|d| d.raw_id()), Some(DisplayIdImpl(20)));
        assert_eq!(bounds_tuple(rel), Some((120.0, 120.0, 900.0, 700.0)));
        assert_eq!(hz, Some(60.0));

        let (display, rel, hz) =
            resolve_display_geometry(Some(cg_rect(1600.0, 250.0, 1000.0, 800.0)), &displays);
        assert_eq!(display.map(|d| d.raw_id()), Some(DisplayIdImpl(30)));
        assert_eq!(bounds_tuple(rel), Some((160.0, 150.0, 1000.0, 800.0)));
        assert_eq!(hz, Some(144.0));

        let (display, rel, hz) =
            resolve_display_geometry(Some(cg_rect(1300.0, 200.0, 600.0, 400.0)), &displays);
        assert_eq!(display.map(|d| d.raw_id()), Some(DisplayIdImpl(10)));
        assert_eq!(bounds_tuple(rel), Some((1300.0, 200.0, 600.0, 400.0)));
        assert_eq!(hz, Some(120.0));

        let (display, rel, hz) =
            resolve_display_geometry(Some(cg_rect(5000.0, 5000.0, 400.0, 300.0)), &displays);
        assert!(display.is_none());
        assert!(rel.is_none());
        assert!(hz.is_none());

        let zero_rect = cg_rect(100.0, 100.0, 0.0, 0.0);
        let (display, rel, hz) = resolve_display_geometry(Some(zero_rect), &displays);
        assert_eq!(
            display.is_some(),
            zero_rect.is_intersects(&displays[0].cg_bounds)
        );
        assert_eq!(rel.is_some(), display.is_some());
        assert_eq!(hz.is_some(), display.is_some());

        let (display, rel, hz) = resolve_display_geometry(None, &displays);
        assert!(display.is_none());
        assert!(rel.is_none());
        assert!(hz.is_none());
    }

    #[test]
    fn lazy_app_icon_encodes_once_and_shares_arc_across_windows() {
        let calls = Arc::new(AtomicUsize::new(0));
        let loader_calls = Arc::clone(&calls);
        let shared_slot = Arc::new(Mutex::new(LazyAppIcon::Unloaded(IconSource::Custom(
            Box::new(move || {
                loader_calls.fetch_add(1, Ordering::SeqCst);
                Some(vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4])
            }),
        ))));

        let make_snapshot = |id: u32, icon: Option<Arc<Mutex<LazyAppIcon>>>| MacosWindowSnapshot {
            window: crate::Window(WindowImpl(id)),
            level: Some(0),
            owner_pid: Some(4242),
            owner_name: Some("Browser".to_string()),
            name: Some(format!("Tab {id}")),
            bundle_identifier: Some("com.example.browser".to_string()),
            is_accessory_application: false,
            logical_bounds: Some(cg_rect_to_logical_bounds(cg_rect(0.0, 0.0, 800.0, 600.0))),
            display: None,
            display_relative_logical_bounds: None,
            refresh_rate: None,
            icon,
        };

        let first = make_snapshot(1, Some(Arc::clone(&shared_slot)));
        let second = make_snapshot(2, Some(Arc::clone(&shared_slot)));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let icon_a = first.app_icon_arc().expect("first icon bytes");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let icon_b = second.app_icon_arc().expect("second icon bytes");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(Arc::ptr_eq(&icon_a, &icon_b));
        assert_eq!(second.app_icon().as_deref(), Some(&*icon_a));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let miss_calls = Arc::new(AtomicUsize::new(0));
        let miss_loader_calls = Arc::clone(&miss_calls);
        let miss_slot = Arc::new(Mutex::new(LazyAppIcon::Unloaded(IconSource::Custom(
            Box::new(move || {
                miss_loader_calls.fetch_add(1, Ordering::SeqCst);
                None
            }),
        ))));
        let miss_a = make_snapshot(3, Some(Arc::clone(&miss_slot)));
        let miss_b = make_snapshot(4, Some(miss_slot));
        assert!(miss_a.app_icon_arc().is_none());
        assert!(miss_b.app_icon_arc().is_none());
        assert_eq!(miss_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    #[ignore = "live macOS desktop parity check"]
    fn macos_snapshots_match_legacy_per_window_queries() {
        let snapshots = WindowImpl::list_macos_snapshots();
        assert!(!snapshots.is_empty(), "expected live macOS windows");

        let mut verified = 0usize;
        let mut icons_by_pid: HashMap<i32, Arc<[u8]>> = HashMap::new();
        let mut pid_dedup_verified = 0usize;

        for snapshot in &snapshots {
            let window = snapshot.window;
            let raw = window.raw_handle();

            let Some(legacy_bounds) = raw.logical_bounds() else {
                continue;
            };
            if bounds_tuple(Some(legacy_bounds)) != bounds_tuple(snapshot.logical_bounds) {
                continue;
            }

            assert_eq!(
                snapshot.level,
                raw.level(),
                "level mismatch for {}",
                window.id()
            );
            assert_eq!(
                snapshot.owner_pid,
                raw.owner_pid(),
                "owner_pid mismatch for {}",
                window.id()
            );
            assert_eq!(
                snapshot.owner_name,
                raw.owner_name(),
                "owner_name mismatch for {}",
                window.id()
            );
            assert_eq!(
                snapshot.name,
                raw.name(),
                "name mismatch for {}",
                window.id()
            );
            assert_eq!(
                snapshot.bundle_identifier,
                raw.bundle_identifier(),
                "bundle_identifier mismatch for {}",
                window.id()
            );
            assert_eq!(
                snapshot.is_accessory_application,
                raw.is_accessory_application(),
                "is_accessory_application mismatch for {}",
                window.id()
            );

            let legacy_display = window.display();
            assert_eq!(
                snapshot.display_id(),
                legacy_display.as_ref().map(crate::Display::id),
                "display_id mismatch for {}",
                window.id()
            );
            assert_eq!(
                bounds_tuple(snapshot.display_relative_logical_bounds),
                bounds_tuple(window.display_relative_logical_bounds()),
                "display_relative_logical_bounds mismatch for {}",
                window.id()
            );
            assert_eq!(
                snapshot.refresh_rate.map(f64::to_bits),
                legacy_display.map(|d| d.refresh_rate().to_bits()),
                "refresh_rate mismatch for {}",
                window.id()
            );

            let snapshot_icon = snapshot.app_icon_arc();
            let legacy_icon = window.app_icon();
            assert_eq!(
                snapshot_icon.as_deref(),
                legacy_icon.as_deref(),
                "app_icon mismatch for {} ({:?})",
                window.id(),
                snapshot.owner_name
            );

            if let (Some(pid), Some(icon)) = (snapshot.owner_pid, snapshot_icon) {
                if let Some(previous) = icons_by_pid.get(&pid) {
                    assert!(
                        Arc::ptr_eq(previous, &icon),
                        "expected shared Arc icon allocation for pid {pid}"
                    );
                    pid_dedup_verified += 1;
                } else {
                    icons_by_pid.insert(pid, icon);
                }
            }

            verified += 1;
        }

        assert!(
            verified > 0,
            "expected at least one stable live window to verify parity"
        );
        println!(
            "verified {verified}/{} live macOS windows ({} shared-PID icon hits)",
            snapshots.len(),
            pid_dedup_verified
        );
    }

    #[test]
    #[ignore = "live macOS desktop parity check"]
    fn macos_geometry_snapshots_match_full_snapshots() {
        let full = WindowImpl::list_macos_snapshots();
        let geom = WindowImpl::list_macos_geometry_snapshots();
        let full_by_id: HashMap<u32, &MacosWindowSnapshot> = full
            .iter()
            .map(|snapshot| (snapshot.window.raw_handle().0, snapshot))
            .collect();

        let mut compared = 0usize;
        for snapshot in &geom {
            let Some(other) = full_by_id.get(&snapshot.window.raw_handle().0) else {
                continue;
            };
            if bounds_tuple(snapshot.logical_bounds) != bounds_tuple(other.logical_bounds) {
                continue;
            }
            assert_eq!(snapshot.level, other.level);
            assert_eq!(snapshot.owner_pid, other.owner_pid);
            assert_eq!(snapshot.owner_name, other.owner_name);
            assert_eq!(snapshot.display_id(), other.display_id());
            assert_eq!(
                bounds_tuple(snapshot.display_relative_logical_bounds),
                bounds_tuple(other.display_relative_logical_bounds)
            );
            compared += 1;
        }
        assert!(compared > 0);
    }

    #[test]
    #[ignore = "live macOS desktop parity check"]
    fn macos_cursor_queries_match_legacy_per_window_scan() {
        let Some(cursor) = get_cursor_position() else {
            return;
        };

        let legacy_containing: Vec<CGWindowID> = WindowImpl::list()
            .into_iter()
            .filter_map(|window| {
                let bounds = window.logical_bounds()?;
                bounds.contains_point(cursor).then_some(window.0)
            })
            .collect();
        let fast_containing: Vec<CGWindowID> = WindowImpl::list_containing_cursor()
            .into_iter()
            .map(|window| window.0)
            .collect();

        let own_pid = std::process::id() as i32;
        let legacy_topmost = |excluded_pid: Option<i32>| -> Option<CGWindowID> {
            let mut candidates: Vec<(CGWindowID, i32)> = WindowImpl::list()
                .into_iter()
                .filter_map(|window| {
                    let bounds = window.logical_bounds()?;
                    if !bounds.contains_point(cursor) {
                        return None;
                    }
                    let level = window.level()?;
                    if level > 5 {
                        return None;
                    }
                    if excluded_pid.is_some() && window.owner_pid() == excluded_pid {
                        return None;
                    }
                    Some((window.0, level))
                })
                .collect();
            candidates.sort_by_key(|(_, level)| std::cmp::Reverse(*level));
            candidates.first().map(|(id, _)| *id)
        };

        if get_cursor_position() == Some(cursor) {
            assert_eq!(fast_containing, legacy_containing);
            assert_eq!(
                WindowImpl::get_topmost_at_cursor().map(|window| window.0),
                legacy_topmost(None)
            );
            assert_eq!(
                WindowImpl::topmost_window_at_cursor_excluding_pid(own_pid)
                    .map(|window| window.raw_handle().0),
                legacy_topmost(Some(own_pid))
            );
        }
    }
}
