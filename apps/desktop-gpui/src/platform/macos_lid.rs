use std::ffi::{c_char, c_void};

use core_foundation::{
    base::{CFType, TCFType, kCFAllocatorDefault},
    boolean::CFBoolean,
    string::CFString,
};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: core_foundation::string::CFStringRef,
        allocator: core_foundation::base::CFAllocatorRef,
        options: u32,
    ) -> core_foundation::base::CFTypeRef;
    fn IOObjectRelease(object: u32) -> i32;
}

pub(crate) fn macos_lid_closed() -> Option<bool> {
    // SAFETY: IOServiceGetMatchingService takes the matching dictionary
    // (a null one finds nothing); the service and the property are
    // released here.
    unsafe {
        let service = IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
        if service == 0 {
            return None;
        }
        let key = CFString::from_static_string("AppleClamshellState");
        let value = IORegistryEntryCreateCFProperty(
            service,
            key.as_concrete_TypeRef(),
            kCFAllocatorDefault,
            0,
        );
        IOObjectRelease(service);
        if value.is_null() {
            return None;
        }
        CFType::wrap_under_create_rule(value)
            .downcast::<CFBoolean>()
            .map(bool::from)
    }
}
