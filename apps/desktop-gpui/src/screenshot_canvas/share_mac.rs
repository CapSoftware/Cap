
use std::path::Path;

use gpui::{Bounds, Pixels, Window};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// `NSMinYEdge` / `NSMaxYEdge` (`NSRectEdge` is an `NSUInteger`).
const MIN_Y_EDGE: usize = 1;
const MAX_Y_EDGE: usize = 3;

/// Show `NSSharingServicePicker` for `path`, hanging off `anchor` (window
/// coordinates, top-left origin). False if AppKit would not show it.
pub(super) fn show_share_picker(window: &Window, path: &Path, anchor: Option<Bounds<Pixels>>) -> bool {
    let Some(ns) = crate::platform::ns_window(window) else {
        return false;
    };
    unsafe {
        let view: *mut AnyObject = msg_send![&*ns, contentView];
        if view.is_null() {
            return false;
        }
        let path = NSString::from_str(&path.to_string_lossy());
        let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*path];
        if url.is_null() {
            return false;
        }
        let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: url];
        let picker: *mut AnyObject = msg_send![class!(NSSharingServicePicker), alloc];
        let picker: *mut AnyObject = msg_send![picker, initWithItems: items];
        if picker.is_null() {
            return false;
        }
        let bounds: NSRect = msg_send![view, bounds];
        let flipped: bool = msg_send![view, isFlipped];
        let (x, y, w, h) = anchor
            .map(|b| {
                (
                    f64::from(f32::from(b.origin.x)),
                    f64::from(f32::from(b.origin.y)),
                    f64::from(f32::from(b.size.width)),
                    f64::from(f32::from(b.size.height)),
                )
            })
            .unwrap_or((bounds.size.width / 2., bounds.size.height - 40., 1., 1.));
        let rect = if flipped {
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
        } else {
            NSRect::new(NSPoint::new(x, bounds.size.height - y - h), NSSize::new(w, h))
        };
        let edge = if flipped { MIN_Y_EDGE } else { MAX_Y_EDGE };
        let _: () = msg_send![picker, showRelativeToRect: rect, ofView: view, preferredEdge: edge];
        // AppKit holds the picker while its menu is up; the +1 from `alloc`
        // is left to it.
    }
    true
}

/// Print `path` scaled to fit one page, through the system print panel. Runs
/// the panel's own modal loop, so call it with no app borrow held.
pub(super) fn print_image(ns: &objc2_app_kit::NSWindow, path: &Path) -> bool {
    const PAGINATION_FIT: isize = 1;
    const SCALE_PROPORTIONALLY_UP_OR_DOWN: usize = 3;
    let _ = ns;
    unsafe {
        let path = NSString::from_str(&path.to_string_lossy());
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithContentsOfFile: &*path];
        let Some(image) = Retained::from_raw(image) else {
            return false;
        };
        let size: NSSize = msg_send![&*image, size];
        let view: *mut AnyObject = msg_send![class!(NSImageView), alloc];
        let view: *mut AnyObject =
            msg_send![view, initWithFrame: NSRect::new(NSPoint::new(0., 0.), size)];
        let Some(view) = Retained::from_raw(view) else {
            return false;
        };
        let _: () = msg_send![&*view, setImage: &*image];
        let _: () = msg_send![&*view, setImageScaling: SCALE_PROPORTIONALLY_UP_OR_DOWN];
        let info: *mut AnyObject = msg_send![class!(NSPrintInfo), sharedPrintInfo];
        let _: () = msg_send![info, setHorizontalPagination: PAGINATION_FIT];
        let _: () = msg_send![info, setVerticalPagination: PAGINATION_FIT];
        let operation: *mut AnyObject =
            msg_send![class!(NSPrintOperation), printOperationWithView: &*view, printInfo: info];
        if operation.is_null() {
            return false;
        }
        let _: bool = msg_send![operation, runOperation];
    }
    true
}
