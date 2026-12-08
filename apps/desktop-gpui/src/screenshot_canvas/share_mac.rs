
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
pub(crate) fn show_share_picker(
    window: &Window,
    path: &Path,
    anchor: Option<Bounds<Pixels>>,
) -> bool {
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
pub(crate) fn print_image(ns: &objc2_app_kit::NSWindow, path: &Path) -> bool {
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

/// Drag Me: the editor hides while a ~115 x 58 shadowed thumbnail of the
/// image follows the pointer, and comes back when the drag ends (dropped or
/// cancelled with Esc). Starts from the mouse event being handled now.
pub(super) fn begin_image_drag(ns: &objc2_app_kit::NSWindow, path: &Path) -> bool {
    const THUMB: (f64, f64) = (115., 58.);
    const MARGIN: f64 = 10.;
    let source = image_drag_source();
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = msg_send![app, currentEvent];
        let view: *mut AnyObject = msg_send![ns, contentView];
        if event.is_null() || view.is_null() || source.is_null() {
            return false;
        }
        let path_string = NSString::from_str(&path.to_string_lossy());
        let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*path_string];
        if url.is_null() {
            return false;
        }
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithContentsOfFile: &*path_string];
        let Some(image) = Retained::from_raw(image) else {
            return false;
        };
        let size: NSSize = msg_send![&*image, size];
        let scale = (THUMB.0 / size.width.max(1.)).min(THUMB.1 / size.height.max(1.));
        let thumb = NSSize::new((size.width * scale).max(1.), (size.height * scale).max(1.));
        let canvas_size = NSSize::new(thumb.width + MARGIN * 2., thumb.height + MARGIN * 2.);
        let contents: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let contents: *mut AnyObject = msg_send![contents, initWithSize: canvas_size];
        let Some(contents) = Retained::from_raw(contents) else {
            return false;
        };
        let _: () = msg_send![&*contents, lockFocus];
        let shadow: *mut AnyObject = msg_send![class!(NSShadow), new];
        if let Some(shadow) = Retained::from_raw(shadow) {
            let color: *mut AnyObject =
                msg_send![class!(NSColor), colorWithWhite: 0f64, alpha: 0.35f64];
            let _: () = msg_send![&*shadow, setShadowColor: color];
            let _: () = msg_send![&*shadow, setShadowBlurRadius: 6f64];
            let _: () = msg_send![&*shadow, setShadowOffset: NSSize::new(0., -2.)];
            let _: () = msg_send![&*shadow, set];
        }
        let target = NSRect::new(NSPoint::new(MARGIN, MARGIN), thumb);
        let from = NSRect::new(NSPoint::new(0., 0.), size);
        let _: () = msg_send![
            &*image,
            drawInRect: target,
            fromRect: from,
            operation: 2usize,
            fraction: 1f64
        ];
        let _: () = msg_send![&*contents, unlockFocus];

        let item: *mut AnyObject = msg_send![class!(NSDraggingItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithPasteboardWriter: url];
        let Some(item) = Retained::from_raw(item) else {
            return false;
        };
        let location: NSPoint = msg_send![event, locationInWindow];
        let point: NSPoint =
            msg_send![view, convertPoint: location, fromView: std::ptr::null_mut::<AnyObject>()];
        let frame = NSRect::new(
            NSPoint::new(point.x - canvas_size.width / 2., point.y - canvas_size.height / 2.),
            canvas_size,
        );
        let _: () = msg_send![&*item, setDraggingFrame: frame, contents: &*contents];
        let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*item];
        let session: *mut AnyObject = msg_send![
            view,
            beginDraggingSessionWithItems: items,
            event: event,
            source: source
        ];
        if session.is_null() {
            return false;
        }
        let _: () = msg_send![session, setAnimatesToStartingPositionsOnCancelOrFail: false];
        DRAGGING_WINDOW.store(ns as *const objc2_app_kit::NSWindow as usize, std::sync::atomic::Ordering::SeqCst);
        let _: () = msg_send![ns, setAlphaValue: 0f64];
        true
    }
}

/// The editor window hidden by the drag in flight, put back when it ends.
static DRAGGING_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `NSDraggingSource` for [`begin_image_drag`]: copy/link/generic outside the
/// app, and the hidden editor comes back when the session ends.
fn image_drag_source() -> *mut AnyObject {
    use std::sync::OnceLock;

    use objc2::runtime::{AnyProtocol, ClassBuilder, NSObject, Sel};
    use objc2::{ClassType, sel};

    unsafe extern "C" fn operation_mask(
        _receiver: *mut AnyObject,
        _selector: Sel,
        _session: *mut AnyObject,
        context: isize,
    ) -> usize {
        const OUTSIDE_APPLICATION: isize = 0;
        const COPY_LINK_GENERIC: usize = 1 | 2 | 4;
        if context == OUTSIDE_APPLICATION { COPY_LINK_GENERIC } else { 0 }
    }

    unsafe extern "C" fn ended(
        _receiver: *mut AnyObject,
        _selector: Sel,
        _session: *mut AnyObject,
        _point: NSPoint,
        _operation: usize,
    ) {
        let window = DRAGGING_WINDOW.swap(0, std::sync::atomic::Ordering::SeqCst) as *mut AnyObject;
        if !window.is_null() {
            unsafe {
                let _: () = msg_send![window, setAlphaValue: 1f64];
            }
        }
    }

    static SOURCE: OnceLock<usize> = OnceLock::new();
    *SOURCE.get_or_init(|| {
        let Some(mut builder) = ClassBuilder::new(c"CapImageDragSource", NSObject::class()) else {
            return 0;
        };
        unsafe {
            builder.add_method(
                sel!(draggingSession:sourceOperationMaskForDraggingContext:),
                operation_mask as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, isize) -> usize,
            );
            builder.add_method(
                sel!(draggingSession:endedAtPoint:operation:),
                ended as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, NSPoint, usize),
            );
        }
        if let Some(protocol) = AnyProtocol::get(c"NSDraggingSource") {
            builder.add_protocol(protocol);
        }
        let class = builder.register();
        let instance: *mut AnyObject = unsafe { msg_send![class, new] };
        instance as usize
    }) as *mut AnyObject
}

/// A modal alert with one text field ("Enter preset name:"). Runs AppKit's
/// own modal loop, so call it with no app borrow held. `None` on Cancel or an
/// empty name.
pub(super) fn prompt_text(message: &str, default: &str, ok: &str, cancel: &str) -> Option<String> {
    unsafe {
        let alert: *mut AnyObject = msg_send![class!(NSAlert), new];
        let alert = Retained::from_raw(alert)?;
        let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(message)];
        let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(ok)];
        let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(cancel)];
        let field: *mut AnyObject = msg_send![class!(NSTextField), alloc];
        let field: *mut AnyObject =
            msg_send![field, initWithFrame: NSRect::new(NSPoint::new(0., 0.), NSSize::new(240., 24.))];
        let field = Retained::from_raw(field)?;
        let _: () = msg_send![&*field, setStringValue: &*NSString::from_str(default)];
        let _: () = msg_send![&*alert, setAccessoryView: &*field];
        let window: *mut AnyObject = msg_send![&*alert, window];
        if !window.is_null() {
            let _: () = msg_send![window, setInitialFirstResponder: &*field];
        }
        let response: isize = msg_send![&*alert, runModal];
        const FIRST_BUTTON: isize = 1000;
        if response != FIRST_BUTTON {
            return None;
        }
        let value: *mut NSString = msg_send![&*field, stringValue];
        if value.is_null() {
            return None;
        }
        let name = (*value).to_string().trim().to_string();
        (!name.is_empty()).then_some(name)
    }
}

