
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

/// The Save as sheet: name, Tags, Where (starting at `directory`) and a
/// Format popup with a help line under it. Answers the chosen path and the
/// index into `formats`, or `None` when cancelled. `separator_after` puts a
/// line under that row, as the project row has.
pub(super) fn begin_save_sheet(
    ns: &objc2_app_kit::NSWindow,
    name: &str,
    directory: &Path,
    formats: &[String],
    separator_after: Option<usize>,
    selected: usize,
    format_label: &str,
    help: &str,
) -> Option<tokio::sync::oneshot::Receiver<Option<(std::path::PathBuf, usize)>>> {
    use std::cell::Cell;

    let popup_index = move |format: usize| match separator_after {
        Some(after) if format > after => format + 1,
        _ => format,
    };
    let format_index = move |row: usize| match separator_after {
        Some(after) if row > after + 1 => row - 1,
        _ => row,
    };
    unsafe {
        let panel: *mut AnyObject = msg_send![class!(NSSavePanel), savePanel];
        let panel = Retained::retain(panel)?;
        let _: () = msg_send![&*panel, setCanCreateDirectories: true];
        let _: () = msg_send![&*panel, setNameFieldStringValue: &*NSString::from_str(name)];
        let dir = NSString::from_str(&directory.to_string_lossy());
        let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*dir, isDirectory: true];
        if !url.is_null() {
            let _: () = msg_send![&*panel, setDirectoryURL: url];
        }

        let accessory: *mut AnyObject = msg_send![class!(NSView), alloc];
        let accessory: *mut AnyObject =
            msg_send![accessory, initWithFrame: NSRect::new(NSPoint::new(0., 0.), NSSize::new(420., 92.))];
        let accessory = Retained::from_raw(accessory)?;

        let label: *mut AnyObject =
            msg_send![class!(NSTextField), labelWithString: &*NSString::from_str(format_label)];
        if !label.is_null() {
            let _: () = msg_send![label, setAlignment: 2isize];
            let _: () = msg_send![label, setFrame: NSRect::new(NSPoint::new(20., 58.), NSSize::new(80., 20.))];
            let _: () = msg_send![&*accessory, addSubview: label];
        }

        let popup: *mut AnyObject = msg_send![class!(NSPopUpButton), alloc];
        let popup: *mut AnyObject = msg_send![
            popup,
            initWithFrame: NSRect::new(NSPoint::new(108., 54.), NSSize::new(210., 26.)),
            pullsDown: false
        ];
        let popup = Retained::from_raw(popup)?;
        let menu: *mut AnyObject = msg_send![&*popup, menu];
        for (index, title) in formats.iter().enumerate() {
            let _: () = msg_send![&*popup, addItemWithTitle: &*NSString::from_str(title)];
            if separator_after == Some(index) && !menu.is_null() {
                let separator: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
                let _: () = msg_send![menu, addItem: separator];
            }
        }
        let _: () = msg_send![&*popup, selectItemAtIndex: popup_index(selected) as isize];
        let _: () = msg_send![&*accessory, addSubview: &*popup];

        let note: *mut AnyObject =
            msg_send![class!(NSTextField), wrappingLabelWithString: &*NSString::from_str(help)];
        if !note.is_null() {
            let size: f64 = msg_send![class!(NSFont), smallSystemFontSize];
            let font: *mut AnyObject = msg_send![class!(NSFont), systemFontOfSize: size];
            let color: *mut AnyObject = msg_send![class!(NSColor), secondaryLabelColor];
            let _: () = msg_send![note, setFont: font];
            let _: () = msg_send![note, setTextColor: color];
            let _: () = msg_send![note, setFrame: NSRect::new(NSPoint::new(108., 8.), NSSize::new(290., 40.))];
            let _: () = msg_send![&*accessory, addSubview: note];
        }
        let _: () = msg_send![&*panel, setAccessoryView: &*accessory];

        let (tx, rx) = tokio::sync::oneshot::channel();
        let tx = Cell::new(Some(tx));
        let answer_panel = panel.clone();
        let answer_popup = popup.clone();
        let block = block2::RcBlock::new(move |response: isize| {
            let answer = (response == 1)
                .then(|| {
                    let url: *mut AnyObject = msg_send![&*answer_panel, URL];
                    if url.is_null() {
                        return None;
                    }
                    let path: *mut NSString = msg_send![url, path];
                    if path.is_null() {
                        return None;
                    }
                    let row: isize = msg_send![&*answer_popup, indexOfSelectedItem];
                    Some((
                        std::path::PathBuf::from((*path).to_string()),
                        format_index(row.max(0) as usize),
                    ))
                })
                .flatten();
            if let Some(tx) = tx.take() {
                let _ = tx.send(answer);
            }
        });
        let _: () = msg_send![&*panel, beginSheetModalForWindow: ns, completionHandler: &*block];
        Some(rx)
    }
}

