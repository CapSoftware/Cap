use std::{ffi::c_void, str::FromStr};

use cidre::{arc, ns, sc};
use cocoa::appkit::NSScreen;
use core_foundation::{
    array::CFArray,
    base::{FromVoid, TCFType},
    number::CFNumber,
    string::CFString,
};
use core_graphics::{
    display::{
        CFDictionary, CGDirectDisplayID, CGDisplay, CGDisplayBounds, CGDisplayCopyDisplayMode,
        CGRect, kCGWindowListOptionIncludingWindow,
    },
    window::{
        CGWindowID, kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
        kCGWindowOwnerName,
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

#[derive(Clone, Copy)]
pub struct WindowImpl(CGWindowID);

impl WindowImpl {
    pub fn list() -> Vec<Self> {
        use core_graphics::window::{
            kCGNullWindowID, kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
        };

        let windows = core_graphics::window::copy_window_info(
            kCGWindowListExcludeDesktopElements | kCGWindowListOptionOnScreenOnly,
            kCGNullWindowID,
        );

        let Some(windows) = windows else {
            return vec![];
        };

        let mut ret = vec![];

        for window in windows.iter() {
            let window_dict =
                unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };

            let Some(number) = (unsafe {
                window_dict
                    .find(kCGWindowNumber)
                    .and_then(|v| CFNumber::from_void(*v).to_i64().map(|v| v as u32))
            }) else {
                continue;
            };

            ret.push(WindowImpl(number));
        }

        ret
    }

    pub fn list_containing_cursor() -> Vec<Self> {
        let Some(cursor) = get_cursor_position() else {
            return vec![];
        };

        Self::list()
            .into_iter()
            .filter_map(|window| {
                let bounds = window.logical_bounds()?;
                bounds.contains_point(cursor).then_some(window)
            })
            .collect()
    }

    pub fn get_topmost_at_cursor() -> Option<Self> {
        let mut windows_with_level = Self::list_containing_cursor()
            .into_iter()
            .filter_map(|window| {
                let level = window.level()?;
                if level > 5 {
                    return None;
                }
                Some((window, level))
            })
            .collect::<Vec<_>>();

        windows_with_level.sort_by_key(|b| std::cmp::Reverse(b.1));

        windows_with_level.first().map(|(window, _)| *window)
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

        unsafe {
            window_dict
                .find(kCGWindowLayer)
                .and_then(|v| CFNumber::from_void(*v).to_i32())
        }
    }

    pub fn owner_name(&self) -> Option<String> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        unsafe {
            window_dict
                .find(kCGWindowOwnerName)
                .map(|v| CFString::from_void(*v).to_string())
        }
    }

    pub fn owner_pid(&self) -> Option<i32> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        let key = CFString::from_static_string("kCGWindowOwnerPID");

        unsafe {
            window_dict
                .find(key.as_concrete_TypeRef())
                .and_then(|v| CFNumber::from_void(*v).to_i32())
        }
    }

    /// How the window server describes this window, shown or not, in one
    /// round trip. `None` when it gave no answer. Asked by id, because the
    /// window list leaves out a minimized or hidden window just as it does a
    /// closed one.
    pub fn listing(&self) -> Option<WindowListing> {
        use core_foundation::array::CFArrayCreate;

        unsafe extern "C" {
            fn CGWindowListCreateDescriptionFromArray(
                windows: core_foundation::array::CFArrayRef,
            ) -> core_foundation::array::CFArrayRef;
        }

        let ids = [self.0 as usize as *const c_void];
        let described = unsafe {
            let ids = CFArray::<*const c_void>::wrap_under_create_rule(CFArrayCreate(
                std::ptr::null(),
                ids.as_ptr(),
                1,
                std::ptr::null(),
            ));
            let described = CGWindowListCreateDescriptionFromArray(ids.as_concrete_TypeRef());
            if described.is_null() {
                return None;
            }
            CFArray::<*const c_void>::wrap_under_create_rule(described)
        };

        let Some(window) = described.get(0) else {
            return Some(WindowListing::Closed);
        };
        let window_dict = unsafe { CFDictionary::<CFString, *const c_void>::from_void(*window) };

        let on_screen_key = CFString::from_static_string("kCGWindowIsOnscreen");
        let alpha_key = CFString::from_static_string("kCGWindowAlpha");
        let on_screen = core_foundation::boolean::CFBoolean::true_value();
        let shown = window_dict
            .find(on_screen_key.as_concrete_TypeRef())
            .is_some_and(|value| *value == on_screen.as_CFTypeRef());
        if !shown {
            return Some(WindowListing::NotShown);
        }

        Some(WindowListing::Shown {
            alpha: window_dict
                .find(alpha_key.as_concrete_TypeRef())
                .and_then(|value| unsafe { CFNumber::from_void(*value) }.to_f64())
                .unwrap_or(1.0),
            area: window_dict
                .find(unsafe { kCGWindowBounds })
                .and_then(|value| unsafe {
                    CGRect::from_dict_representation(&CFDictionary::from_void(*value))
                })
                .map_or(0.0, |rect| rect.size.width * rect.size.height),
        })
    }

    /// Which Space the window is on. `None` when the window server does not
    /// say.
    pub fn space(&self) -> Option<WindowSpace> {
        spaces::window_space(spaces::api(), self.0)
    }

    /// The alpha of a window that is shown, read without the description
    /// the window server builds for [`Self::listing`]. `None` when this
    /// cannot say: the window is not shown, the calls are missing, or one of
    /// them failed. `listing` answers then.
    pub fn shown_alpha(&self) -> Option<f64> {
        spaces::shown_alpha(spaces::reader(), self.0)
    }

    pub fn bundle_identifier(&self) -> Option<String> {
        let pid = self.owner_pid()?;

        use objc::rc::autoreleasepool;

        autoreleasepool(|| unsafe {
            use cocoa::base::id;
            use cocoa::foundation::NSString;
            use objc::{class, msg_send, sel, sel_impl};

            let app: id = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            let app = (!app.is_null()).then_some(app)?;

            let bundle_identifier: id = msg_send![app, bundleIdentifier];
            let bundle_identifier = (!bundle_identifier.is_null()).then_some(bundle_identifier)?;

            let cstr = NSString::UTF8String(bundle_identifier);
            let cstr = (!cstr.is_null()).then_some(cstr)?;

            Some(
                std::ffi::CStr::from_ptr(cstr)
                    .to_string_lossy()
                    .into_owned(),
            )
        })
    }

    pub fn is_accessory_application(&self) -> bool {
        let Some(pid) = self.owner_pid() else {
            return false;
        };

        use objc::rc::autoreleasepool;

        autoreleasepool(|| unsafe {
            use cocoa::appkit::{
                NSApplicationActivationPolicy, NSApplicationActivationPolicyAccessory,
            };
            use cocoa::base::id;
            use objc::{class, msg_send, sel, sel_impl};

            let app: id = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            if app.is_null() {
                return false;
            }

            let activation_policy: NSApplicationActivationPolicy = msg_send![app, activationPolicy];
            activation_policy == NSApplicationActivationPolicyAccessory
        })
    }

    pub fn name(&self) -> Option<String> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        unsafe {
            window_dict
                .find(kCGWindowName)
                .map(|v| CFString::from_void(*v).to_string())
        }
    }

    pub fn logical_bounds(&self) -> Option<LogicalBounds> {
        let windows =
            core_graphics::window::copy_window_info(kCGWindowListOptionIncludingWindow, self.0)?;

        let window_dict =
            unsafe { CFDictionary::<CFString, *const c_void>::from_void(*windows.get(0)?) };

        unsafe {
            window_dict
                .find(kCGWindowBounds)
                .and_then(|v| CGRect::from_dict_representation(&CFDictionary::from_void(*v)))
        }
        .map(|rect| LogicalBounds {
            position: LogicalPosition {
                x: rect.origin.x,
                y: rect.origin.y,
            },
            size: LogicalSize {
                width: rect.size.width,
                height: rect.size.height,
            },
        })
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
        use cocoa::base::{id, nil};
        use cocoa::foundation::{NSArray, NSAutoreleasePool, NSPoint, NSRect, NSSize, NSString};
        use objc::{class, msg_send, sel, sel_impl};

        let owner_name = self.owner_name()?;

        unsafe {
            let pool = NSAutoreleasePool::new(nil);

            let workspace_class = class!(NSWorkspace);
            let workspace: id = msg_send![workspace_class, sharedWorkspace];
            let running_apps: id = msg_send![workspace, runningApplications];
            let app_count = NSArray::count(running_apps);

            let result = (0..app_count).find_map(|i| {
                let app: id = running_apps.objectAtIndex(i);
                let localized_name: id = msg_send![app, localizedName];

                if localized_name.is_null() {
                    return None;
                }

                let name_str = NSString::UTF8String(localized_name);
                if name_str.is_null() {
                    return None;
                }

                let name = std::ffi::CStr::from_ptr(name_str)
                    .to_string_lossy()
                    .to_string();

                if name != owner_name {
                    return None;
                }

                let icon: id = msg_send![app, icon];
                if icon.is_null() {
                    return None;
                }

                let mut bounds = NSRect::new(NSPoint::new(0., 0.), NSSize::new(128., 128.));
                let image: *mut std::ffi::c_void = msg_send![
                    icon,
                    CGImageForProposedRect: &mut bounds
                    context: nil
                    hints: nil
                ];
                if image.is_null() {
                    return None;
                }

                let bitmap_rep_class = class!(NSBitmapImageRep);
                let bitmap_rep: id = msg_send![bitmap_rep_class, alloc];
                let bitmap_rep: id = msg_send![bitmap_rep, initWithCGImage: image];
                if bitmap_rep.is_null() {
                    return None;
                }
                let bitmap_rep: id = msg_send![bitmap_rep, autorelease];

                let png_data: id = msg_send![
                    bitmap_rep,
                    representationUsingType: 4u64 // NSBitmapImageFileTypePNG
                    properties: nil
                ];
                if png_data.is_null() {
                    return None;
                }

                let length: usize = msg_send![png_data, length];
                let bytes_ptr: *const u8 = msg_send![png_data, bytes];

                if bytes_ptr.is_null() || length == 0 {
                    return None;
                }

                let bytes = std::slice::from_raw_parts(bytes_ptr, length);
                Some(bytes.to_vec())
            });

            pool.drain();
            result
        }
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowListing {
    /// A closing window fades out: `alpha` falls before it stops being shown.
    /// A window being minimized shrinks toward the Dock: `area` falls.
    Shown { alpha: f64, area: f64 },
    /// Minimized, hidden with its app, closed with its app keeping it, on a
    /// Space that is not showing, or on its way between Spaces.
    NotShown,
    /// Gone: closed for good, or its app quit.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowSpace {
    /// A Space some display is showing. A minimized, hidden or closed window
    /// stays on its Space.
    Showing,
    Elsewhere,
    /// On no Space: on its way into or out of full screen.
    Between,
}

/// Whether the app with this process id is hidden.
pub fn app_is_hidden(pid: i32) -> bool {
    use objc::rc::autoreleasepool;

    autoreleasepool(|| unsafe {
        use cocoa::base::id;
        use objc::{class, msg_send, sel, sel_impl};

        let app: id = msg_send![
            class!(NSRunningApplication),
            runningApplicationWithProcessIdentifier: pid
        ];
        if app.is_null() {
            return false;
        }
        let hidden: objc::runtime::BOOL = msg_send![app, isHidden];
        hidden != objc::runtime::NO
    })
}

/// Which Space a window is on is not public API, so the calls are looked up
/// when first used and every answer is checked for its shape before it is
/// read: anything unexpected is no answer.
mod spaces {
    use super::*;
    use core_foundation::{
        array::{CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFArrayRef},
        base::{CFGetTypeID, CFRelease, CFTypeRef},
        dictionary::{CFDictionaryGetTypeID, CFDictionaryGetValue, CFDictionaryRef},
        number::{CFNumberGetTypeID, CFNumberRef},
    };
    use std::{
        ffi::{CStr, c_char, c_int},
        sync::OnceLock,
    };

    type MainConnection = unsafe extern "C" fn() -> c_int;
    type CopySpacesForWindows = unsafe extern "C" fn(c_int, c_int, CFArrayRef) -> CFTypeRef;
    type CopyManagedDisplaySpaces = unsafe extern "C" fn(c_int) -> CFTypeRef;

    const ALL_SPACES: c_int = 7;
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    pub(super) struct Api {
        main_connection: MainConnection,
        spaces_for_windows: CopySpacesForWindows,
        display_spaces: CopyManagedDisplaySpaces,
    }

    /// An answer the caller owns, of whatever type it turns out to be.
    struct Answer(CFTypeRef);

    impl Drop for Answer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn symbol(name: &CStr) -> Option<*mut c_void> {
        let address = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
        (!address.is_null()).then_some(address)
    }

    fn resolve(
        main_connection: &CStr,
        spaces_for_windows: &CStr,
        display_spaces: &CStr,
    ) -> Option<Api> {
        let main_connection = symbol(main_connection)?;
        let spaces_for_windows = symbol(spaces_for_windows)?;
        let display_spaces = symbol(display_spaces)?;
        unsafe {
            Some(Api {
                main_connection: std::mem::transmute::<*mut c_void, MainConnection>(
                    main_connection,
                ),
                spaces_for_windows: std::mem::transmute::<*mut c_void, CopySpacesForWindows>(
                    spaces_for_windows,
                ),
                display_spaces: std::mem::transmute::<*mut c_void, CopyManagedDisplaySpaces>(
                    display_spaces,
                ),
            })
        }
    }

    pub(super) fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            resolve(
                c"CGSMainConnectionID",
                c"CGSCopySpacesForWindows",
                c"CGSCopyManagedDisplaySpaces",
            )
        })
        .as_ref()
    }

    type GetWindowAlpha = unsafe extern "C" fn(c_int, CGWindowID, *mut f32) -> c_int;
    type WindowIsOrderedIn = unsafe extern "C" fn(c_int, CGWindowID, *mut u8) -> c_int;

    pub(super) struct Reader {
        main_connection: MainConnection,
        alpha: GetWindowAlpha,
        ordered_in: WindowIsOrderedIn,
    }

    fn resolve_reader(main_connection: &CStr, alpha: &CStr, ordered_in: &CStr) -> Option<Reader> {
        let main_connection = symbol(main_connection)?;
        let alpha = symbol(alpha)?;
        let ordered_in = symbol(ordered_in)?;
        unsafe {
            Some(Reader {
                main_connection: std::mem::transmute::<*mut c_void, MainConnection>(
                    main_connection,
                ),
                alpha: std::mem::transmute::<*mut c_void, GetWindowAlpha>(alpha),
                ordered_in: std::mem::transmute::<*mut c_void, WindowIsOrderedIn>(ordered_in),
            })
        }
    }

    pub(super) fn reader() -> Option<&'static Reader> {
        static READER: OnceLock<Option<Reader>> = OnceLock::new();
        READER
            .get_or_init(|| {
                resolve_reader(
                    c"CGSMainConnectionID",
                    c"CGSGetWindowAlpha",
                    c"CGSWindowIsOrderedIn",
                )
            })
            .as_ref()
    }

    /// `None` without the calls, when one reports an error, when the window
    /// is not ordered in, or when the answer is not an alpha.
    pub(super) fn shown_alpha(reader: Option<&Reader>, window: CGWindowID) -> Option<f64> {
        let reader = reader?;
        let (mut alpha, mut ordered_in) = (f32::NAN, 0u8);
        let failed = unsafe {
            let connection = (reader.main_connection)();
            (reader.alpha)(connection, window, &mut alpha) != 0
                || (reader.ordered_in)(connection, window, &mut ordered_in) != 0
        };
        alpha_of_shown(failed, ordered_in, alpha)
    }

    fn alpha_of_shown(failed: bool, ordered_in: u8, alpha: f32) -> Option<f64> {
        (!failed && ordered_in == 1 && (0.0..=1.0).contains(&alpha)).then_some(f64::from(alpha))
    }

    fn is_a(value: CFTypeRef, type_id: core_foundation::base::CFTypeID) -> bool {
        !value.is_null() && unsafe { CFGetTypeID(value) } == type_id
    }

    fn number(value: CFTypeRef) -> Option<i64> {
        if !is_a(value, unsafe { CFNumberGetTypeID() }) {
            return None;
        }
        unsafe { CFNumber::wrap_under_get_rule(value as CFNumberRef) }.to_i64()
    }

    fn items(array: CFTypeRef) -> Option<Vec<CFTypeRef>> {
        if !is_a(array, unsafe { CFArrayGetTypeID() }) {
            return None;
        }
        let array = array as CFArrayRef;
        Some(
            (0..unsafe { CFArrayGetCount(array) })
                .map(|index| unsafe { CFArrayGetValueAtIndex(array, index) })
                .collect(),
        )
    }

    /// The Spaces a window is on: an array of numbers.
    fn window_spaces(answer: CFTypeRef) -> Option<Vec<i64>> {
        items(answer)?.into_iter().map(number).collect()
    }

    /// The Space each display shows: an array of dictionaries, each with a
    /// "Current Space" dictionary that carries the Space's id.
    fn showing_spaces(answer: CFTypeRef) -> Option<Vec<i64>> {
        let current_space_key = CFString::from_static_string("Current Space");
        let id_keys = [
            CFString::from_static_string("id64"),
            CFString::from_static_string("ManagedSpaceID"),
        ];
        let dictionary = unsafe { CFDictionaryGetTypeID() };
        let value = |of: CFTypeRef, key: &CFString| unsafe {
            CFDictionaryGetValue(of as CFDictionaryRef, key.as_CFTypeRef())
        };

        let mut showing = Vec::new();
        for display in items(answer)? {
            if !is_a(display, dictionary) {
                return None;
            }
            let current = value(display, &current_space_key);
            if current.is_null() {
                continue;
            }
            if !is_a(current, dictionary) {
                return None;
            }
            for key in &id_keys {
                let id = value(current, key);
                if !id.is_null() {
                    showing.push(number(id)?);
                }
            }
        }
        (!showing.is_empty()).then_some(showing)
    }

    /// `None` without the calls, or when an answer is not shaped as expected.
    pub(super) fn window_space(api: Option<&Api>, window: CGWindowID) -> Option<WindowSpace> {
        let api = api?;

        let (on, showing) = unsafe {
            let connection = (api.main_connection)();
            let windows = CFArray::from_CFTypes(&[CFNumber::from(i64::from(window))]);
            (
                Answer((api.spaces_for_windows)(
                    connection,
                    ALL_SPACES,
                    windows.as_concrete_TypeRef(),
                )),
                Answer((api.display_spaces)(connection)),
            )
        };
        space_of(window_spaces(on.0)?, showing_spaces(showing.0))
    }

    fn space_of(on: Vec<i64>, showing: Option<Vec<i64>>) -> Option<WindowSpace> {
        if on.is_empty() {
            return Some(WindowSpace::Between);
        }
        let showing = showing?;
        Some(if on.iter().any(|space| showing.contains(space)) {
            WindowSpace::Showing
        } else {
            WindowSpace::Elsewhere
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use core_foundation::{base::CFType, dictionary::CFDictionary as Dictionary};

        #[test]
        fn a_missing_call_is_no_answer() {
            assert!(
                resolve(
                    c"CGSMainConnectionID",
                    c"CapNoSuchWindowServerCall",
                    c"CGSCopyManagedDisplaySpaces",
                )
                .is_none()
            );
            assert_eq!(window_space(None, 1), None);
        }

        #[test]
        fn an_answer_of_another_shape_is_no_answer() {
            let text = CFString::from_static_string("7");
            let numbers = CFArray::from_CFTypes(&[CFNumber::from(7i64), CFNumber::from(9i64)]);
            let texts = CFArray::from_CFTypes(&[text.clone()]);

            assert_eq!(window_spaces(std::ptr::null()), None);
            assert_eq!(window_spaces(text.as_CFTypeRef()), None);
            assert_eq!(window_spaces(texts.as_CFTypeRef()), None);
            assert_eq!(window_spaces(numbers.as_CFTypeRef()), Some(vec![7, 9]));

            assert_eq!(showing_spaces(std::ptr::null()), None);
            assert_eq!(showing_spaces(text.as_CFTypeRef()), None);
            assert_eq!(showing_spaces(numbers.as_CFTypeRef()), None);

            let current = |id: CFType| {
                let space = Dictionary::from_CFType_pairs(&[(
                    CFString::from_static_string("id64").as_CFType(),
                    id,
                )]);
                CFArray::from_CFTypes(&[Dictionary::from_CFType_pairs(&[(
                    CFString::from_static_string("Current Space").as_CFType(),
                    space.as_CFType(),
                )])])
            };
            assert_eq!(
                showing_spaces(current(CFNumber::from(7i64).as_CFType()).as_CFTypeRef()),
                Some(vec![7])
            );
            assert_eq!(
                showing_spaces(current(text.as_CFType()).as_CFTypeRef()),
                None
            );
            let not_a_space = CFArray::from_CFTypes(&[Dictionary::from_CFType_pairs(&[(
                CFString::from_static_string("Current Space").as_CFType(),
                text.as_CFType(),
            )])]);
            assert_eq!(showing_spaces(not_a_space.as_CFTypeRef()), None);
        }

        #[test]
        fn an_alpha_that_cannot_be_trusted_is_no_alpha() {
            assert!(
                resolve_reader(
                    c"CGSMainConnectionID",
                    c"CGSGetWindowAlpha",
                    c"CapNoSuchWindowServerCall",
                )
                .is_none()
            );
            assert_eq!(shown_alpha(None, 1), None);
            assert_eq!(shown_alpha(reader(), 4_294_967_294), None);

            assert_eq!(alpha_of_shown(false, 1, 0.5), Some(0.5));
            assert_eq!(alpha_of_shown(true, 1, 1.0), None);
            assert_eq!(alpha_of_shown(false, 0, 1.0), None);
            assert_eq!(alpha_of_shown(false, 7, 1.0), None);
            assert_eq!(alpha_of_shown(false, 1, f32::NAN), None);
            assert_eq!(alpha_of_shown(false, 1, 1.5), None);
            assert_eq!(alpha_of_shown(false, 1, -0.1), None);
        }

        #[test]
        fn a_window_is_placed_by_the_spaces_it_is_on() {
            assert_eq!(space_of(vec![], None), Some(WindowSpace::Between));
            assert_eq!(space_of(vec![3], None), None);
            assert_eq!(
                space_of(vec![3], Some(vec![1, 3])),
                Some(WindowSpace::Showing)
            );
            assert_eq!(
                space_of(vec![3], Some(vec![1])),
                Some(WindowSpace::Elsewhere)
            );
        }
    }
}
