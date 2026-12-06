use std::ffi::CStr;
use std::sync::OnceLock;

use objc2::runtime::{AnyObject, ClassBuilder, NSObject, Sel};
use objc2::{ClassType, class, msg_send, sel};
use objc2_foundation::NSString;

use crate::deeplink::ServiceItem;
use crate::image_open::Then;

const MAX_ITEMS: usize = 16;

type Handler =
    unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject, *mut *mut AnyObject);

unsafe extern "C" fn edit(
    _this: *mut AnyObject,
    _selector: Sel,
    pasteboard: *mut AnyObject,
    _user_data: *mut AnyObject,
    _error: *mut *mut AnyObject,
) {
    unsafe { take(pasteboard, Then::Edit) }
}

unsafe extern "C" fn pin(
    _this: *mut AnyObject,
    _selector: Sel,
    pasteboard: *mut AnyObject,
    _user_data: *mut AnyObject,
    _error: *mut *mut AnyObject,
) {
    unsafe { take(pasteboard, Then::Pin) }
}

pub fn install() {
    static PROVIDER: OnceLock<usize> = OnceLock::new();
    let provider = *PROVIDER.get_or_init(|| {
        let Some(mut builder) = ClassBuilder::new(c"CapImageServices", NSObject::class()) else {
            return 0;
        };
        unsafe {
            builder.add_method(sel!(editImageInCap:userData:error:), edit as Handler);
            builder.add_method(sel!(pinImageWithCap:userData:error:), pin as Handler);
        }
        let class = builder.register();
        let instance: *mut AnyObject = unsafe { msg_send![class, new] };
        instance as usize
    });
    if provider == 0 {
        tracing::warn!("the Services menu entries are not available");
        return;
    }
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setServicesProvider: provider as *mut AnyObject];
    }
}

unsafe fn string(object: *mut AnyObject) -> Option<String> {
    if object.is_null() {
        return None;
    }
    let utf8: *const std::ffi::c_char = unsafe { msg_send![object, UTF8String] };
    (!utf8.is_null()).then(|| {
        unsafe { CStr::from_ptr(utf8) }
            .to_string_lossy()
            .into_owned()
    })
}

enum Data {
    Bytes(Vec<u8>),
    TooLarge,
}

unsafe fn data(object: *mut AnyObject) -> Option<Data> {
    if object.is_null() {
        return None;
    }
    let length: usize = unsafe { msg_send![object, length] };
    if length == 0 {
        return None;
    }
    if length as u64 > crate::image_open::MAX_FILE_BYTES {
        return Some(Data::TooLarge);
    }
    let bytes: *const u8 = unsafe { msg_send![object, bytes] };
    (!bytes.is_null())
        .then(|| Data::Bytes(unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec()))
}

/// Finder sends file reference URLs (`file:///.file/id=...`), which only
/// name the file once resolved to its path.
unsafe fn file_path(raw: *mut AnyObject) -> Option<std::path::PathBuf> {
    if raw.is_null() {
        return None;
    }
    unsafe {
        let url: *mut AnyObject = msg_send![class!(NSURL), URLWithString: raw];
        if url.is_null() {
            return None;
        }
        let resolved: *mut AnyObject = msg_send![url, filePathURL];
        if resolved.is_null() {
            return None;
        }
        let path: *mut AnyObject = msg_send![resolved, path];
        string(path).map(std::path::PathBuf::from)
    }
}

/// Files first (Finder sends each selected file), else the image itself (an
/// app such as Preview sends its selection as PNG or TIFF data).
unsafe fn take(pasteboard: *mut AnyObject, then: Then) {
    if pasteboard.is_null() {
        return;
    }
    let mut files = Vec::new();
    let mut skipped = 0;
    unsafe {
        let items: *mut AnyObject = msg_send![pasteboard, pasteboardItems];
        let count: usize = if items.is_null() {
            0
        } else {
            msg_send![items, count]
        };
        skipped = count.saturating_sub(MAX_ITEMS);
        let file_url = NSString::from_str("public.file-url");
        for index in 0..count.min(MAX_ITEMS) {
            let item: *mut AnyObject = msg_send![items, objectAtIndex: index];
            let raw: *mut AnyObject = msg_send![item, stringForType: &*file_url];
            if let Some(path) = file_path(raw) {
                files.push(path);
            }
        }
    }
    if !files.is_empty() {
        for path in files {
            crate::deeplink::submit_service(ServiceItem::File(path), then);
        }
        if skipped > 0 {
            crate::deeplink::submit_service(ServiceItem::Skipped(MAX_ITEMS), then);
        }
        return;
    }
    let mut too_large = false;
    for kind in ["public.png", "public.tiff"] {
        let found = unsafe {
            let kind = NSString::from_str(kind);
            let object: *mut AnyObject = msg_send![pasteboard, dataForType: &*kind];
            data(object)
        };
        match found {
            Some(Data::Bytes(bytes)) => {
                crate::deeplink::submit_service(ServiceItem::Data(bytes), then);
                return;
            }
            Some(Data::TooLarge) => too_large = true,
            None => {}
        }
    }
    if too_large {
        crate::deeplink::submit_service(ServiceItem::TooLarge, then);
        return;
    }
    tracing::info!("the Services menu sent no image Cap can open");
}
