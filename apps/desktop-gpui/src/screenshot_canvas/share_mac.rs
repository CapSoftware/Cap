//! The system share menu (AirDrop, Mail, Messages, ...) for a rendered file,
//! shown from the bottom bar's Share button.

use std::path::Path;

use gpui::{Bounds, Pixels, Window};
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
        // Open upward from the bottom bar.
        let edge = if flipped { MIN_Y_EDGE } else { MAX_Y_EDGE };
        let _: () = msg_send![picker, showRelativeToRect: rect, ofView: view, preferredEdge: edge];
        // AppKit holds the picker while its menu is up; the +1 from `alloc`
        // is left to it.
    }
    true
}
