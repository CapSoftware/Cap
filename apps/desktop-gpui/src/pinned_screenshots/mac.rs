//! AppKit pieces of a pin: its right-click menu and dragging the image out.

use std::{
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicIsize, Ordering},
    },
};

use gpui::Window;
use objc2::{
    ClassType as _, class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, AnyProtocol, ClassBuilder, NSObject, Sel},
    sel,
};
use objc2_app_kit::{NSColor, NSWindow};
use objc2_core_graphics::CGMutablePath;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction, kCAFillRuleEvenOdd};

use super::MenuRow;

/// The tag of the row picked from the open menu, `0` for none. One menu is
/// open at a time: AppKit tracks it modally.
static PICKED: AtomicIsize = AtomicIsize::new(0);

/// `NSEventModifierFlagOption`.
const OPTION_FLAG: usize = 1 << 19;
/// `NSEventModifierFlagCommand`.
const COMMAND_FLAG: usize = 1 << 20;
const CONTROL_STATE_ON: isize = 1;
const CONTROL_STATE_OFF: isize = 0;
/// The drag image's longer side, in points.
const DRAG_IMAGE_SIDE: f64 = 160.;

/// Show `rows` as a native menu at the pointer and return the picked row's
/// id. Blocks while the menu is open, so the caller holds no gpui borrow.
pub fn show_menu(rows: &[MenuRow]) -> Option<u32> {
    let target = menu_target()?;
    PICKED.store(0, Ordering::SeqCst);
    unsafe {
        let menu: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let empty = NSString::from_str("");
        let menu: *mut AnyObject = msg_send![menu, initWithTitle: &*empty];
        if menu.is_null() {
            return None;
        }
        let _: () = msg_send![menu, setAutoenablesItems: false];
        // A light menu in either appearance, like the reference.
        let aqua = NSString::from_str("NSAppearanceNameAqua");
        let appearance: *mut AnyObject = msg_send![class!(NSAppearance), appearanceNamed: &*aqua];
        if !appearance.is_null() {
            let _: () = msg_send![menu, setAppearance: appearance];
        }
        for row in rows {
            let item: *mut AnyObject = match row {
                MenuRow::Separator => msg_send![class!(NSMenuItem), separatorItem],
                MenuRow::Header(title) => {
                    let title = NSString::from_str(title);
                    let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
                    let item: *mut AnyObject = msg_send![
                        item,
                        initWithTitle: &*title,
                        action: sel!(pick:),
                        keyEquivalent: &*empty
                    ];
                    if item.is_null() {
                        continue;
                    }
                    // No target and disabled (the menu does not auto-enable):
                    // a label, never picked.
                    let _: () = msg_send![item, setEnabled: false];
                    let _: () = msg_send![menu, addItem: item];
                    let _: () = msg_send![item, release];
                    continue;
                }
                MenuRow::Item {
                    id,
                    title,
                    checked,
                    key,
                } => {
                    let title = NSString::from_str(title);
                    let equivalent = NSString::from_str(key.map_or("", |key| key.key));
                    let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
                    let item: *mut AnyObject = msg_send![
                        item,
                        initWithTitle: &*title,
                        action: sel!(pick:),
                        keyEquivalent: &*equivalent
                    ];
                    if item.is_null() {
                        continue;
                    }
                    let mask: usize = match key {
                        Some(key) if key.command => COMMAND_FLAG,
                        _ => 0,
                    };
                    let _: () = msg_send![item, setKeyEquivalentModifierMask: mask];
                    let _: () = msg_send![item, setTarget: target];
                    let _: () = msg_send![item, setTag: *id as isize];
                    let _: () = msg_send![item, setEnabled: true];
                    let state: isize = if *checked {
                        CONTROL_STATE_ON
                    } else {
                        CONTROL_STATE_OFF
                    };
                    let _: () = msg_send![item, setState: state];
                    let _: () = msg_send![menu, addItem: item];
                    let _: () = msg_send![item, release];
                    continue;
                }
            };
            if !item.is_null() {
                let _: () = msg_send![menu, addItem: item];
            }
        }
        let location: NSPoint = msg_send![class!(NSEvent), mouseLocation];
        let _: bool = msg_send![
            menu,
            popUpMenuPositioningItem: std::ptr::null_mut::<AnyObject>(),
            atLocation: location,
            inView: std::ptr::null_mut::<AnyObject>()
        ];
        let _: () = msg_send![menu, release];
    }
    let picked = PICKED.swap(0, Ordering::SeqCst);
    (picked > 0).then_some(picked as u32)
}

/// Room around the pin for its shadow to fall off.
const SHADOW_MARGIN: f64 = 28.;
/// Tuned against the reference pin's measured edge profile.
const SHADOW_OPACITY: f32 = 0.34;
const SHADOW_RADIUS: f64 = 7.;
const SHADOW_OFFSET_Y: f64 = -2.;
/// The Border setting: a 1 pt dark line just outside the pin, measured on the
/// reference at about 35 % black over the page.
const RIM_ALPHA: f64 = 0.35;

/// The pin's shadow, drawn by a click-through child window behind it. AppKit
/// gives a key window a heavier shadow than an idle one, and a pin is key so
/// it can take its keys; the reference keeps the light one, so the shadow is
/// drawn here instead of by the window server. AppKit moves a child window with
/// its parent, so window drags need nothing.
pub struct ShadowWindow {
    child: Retained<AnyObject>,
    parent: Retained<objc2_app_kit::NSWindow>,
    shadow: Retained<CALayer>,
    mask: Retained<CAShapeLayer>,
    rim: Retained<CAShapeLayer>,
    last: Option<(f64, f64, f64, f64, f32, bool, bool)>,
    last_size: Option<(f64, f64)>,
}

impl ShadowWindow {
    pub fn attach(window: &Window) -> Option<Self> {
        let parent = crate::platform::ns_window(window)?;
        let frame = parent.frame();
        let shadow = CALayer::new();
        let mask = CAShapeLayer::new();
        shadow.setShadowColor(Some(&NSColor::blackColor().CGColor()));
        shadow.setShadowOpacity(SHADOW_OPACITY);
        shadow.setShadowRadius(SHADOW_RADIUS);
        shadow.setShadowOffset(NSSize::new(0., SHADOW_OFFSET_Y));
        mask.setFillRule(unsafe { kCAFillRuleEvenOdd });
        unsafe { shadow.setMask(Some(&mask)) };
        let rim = CAShapeLayer::new();
        rim.setFillColor(None);
        rim.setStrokeColor(Some(
            &NSColor::colorWithWhite_alpha(0., RIM_ALPHA).CGColor(),
        ));
        rim.setLineWidth(1.);
        unsafe {
            let child: *mut AnyObject = msg_send![class!(NSWindow), alloc];
            const BORDERLESS: usize = 0;
            const BUFFERED: usize = 2;
            let child: *mut AnyObject = msg_send![
                child,
                initWithContentRect: outset(frame),
                styleMask: BORDERLESS,
                backing: BUFFERED,
                defer: false
            ];
            let child = Retained::from_raw(child)?;
            let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
            let _: () = msg_send![&*child, setReleasedWhenClosed: false];
            let _: () = msg_send![&*child, setOpaque: false];
            let _: () = msg_send![&*child, setBackgroundColor: clear];
            let _: () = msg_send![&*child, setHasShadow: false];
            let _: () = msg_send![&*child, setIgnoresMouseEvents: true];
            let _: () = msg_send![&*child, setLevel: parent.level()];
            let behavior: usize = msg_send![&*parent, collectionBehavior];
            let _: () = msg_send![&*child, setCollectionBehavior: behavior];
            const ANIMATION_NONE: isize = 2;
            let _: () = msg_send![&*child, setAnimationBehavior: ANIMATION_NONE];
            let view: *mut AnyObject = msg_send![&*child, contentView];
            let _: () = msg_send![view, setWantsLayer: true];
            let root: *mut AnyObject = msg_send![view, layer];
            if root.is_null() {
                return None;
            }
            let _: () = msg_send![root, addSublayer: &*shadow];
            let _: () = msg_send![root, addSublayer: &*rim];
            const BELOW: isize = -1;
            let _: () = msg_send![&*parent, addChildWindow: &*child, ordered: BELOW];
            Some(Self {
                child,
                parent,
                shadow,
                mask,
                rim,
                last: None,
                last_size: None,
            })
        }
    }

    /// Follow the pin: its frame, the drawn image's scale about its centre
    /// (appear and close), the corner radius, the pin's opacity, and the
    /// Shadow and Border settings.
    pub fn update(&mut self, scale: f64, radius: f64, opacity: f32, shadow: bool, border: bool) {
        // AppKit moves a child window with its parent, so only a change of
        // size or look needs work here; `setFrame:` is a synchronous window
        // server call and must not run on every frame.
        let frame = self.parent.frame();
        let wanted = outset(frame);
        let key = (
            frame.size.width,
            frame.size.height,
            scale,
            radius,
            opacity,
            shadow,
            border,
        );
        if self.last == Some(key) {
            return;
        }
        self.last = Some(key);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let size = (frame.size.width, frame.size.height);
        if self.last_size != Some(size) {
            self.last_size = Some(size);
            unsafe {
                let _: () = msg_send![&*self.child, setFrame: wanted, display: false];
            }
        }
        let (w, h) = (frame.size.width * scale, frame.size.height * scale);
        let shape = NSRect::new(
            NSPoint::new(
                SHADOW_MARGIN + (frame.size.width - w) / 2.,
                SHADOW_MARGIN + (frame.size.height - h) / 2.,
            ),
            NSSize::new(w, h),
        );
        let bounds = NSRect::new(NSPoint::new(0., 0.), wanted.size);
        self.shadow.setFrame(bounds);
        self.mask.setFrame(bounds);
        let r = radius.min(w / 2.).min(h / 2.).max(0.);
        let rounded = CGMutablePath::new();
        let outside = CGMutablePath::new();
        unsafe {
            CGMutablePath::add_rounded_rect(Some(&rounded), std::ptr::null(), shape, r, r);
            CGMutablePath::add_rect(Some(&outside), std::ptr::null(), bounds);
            CGMutablePath::add_rounded_rect(Some(&outside), std::ptr::null(), shape, r, r);
        }
        self.shadow.setShadowPath(Some(&rounded));
        // Only what lies outside the pin: under a faded pin the shadow must
        // not show through.
        self.mask.setPath(Some(&outside));
        self.shadow.setOpacity(if shadow { opacity } else { 0. });
        let rim_rect = NSRect::new(
            NSPoint::new(shape.origin.x - 0.5, shape.origin.y - 0.5),
            NSSize::new(shape.size.width + 1., shape.size.height + 1.),
        );
        let rim_path = CGMutablePath::new();
        unsafe {
            CGMutablePath::add_rounded_rect(
                Some(&rim_path),
                std::ptr::null(),
                rim_rect,
                r + 0.5,
                r + 0.5,
            );
        }
        self.rim.setFrame(bounds);
        self.rim.setPath(Some(&rim_path));
        self.rim.setOpacity(if border { opacity } else { 0. });
        CATransaction::commit();
    }
}

impl Drop for ShadowWindow {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.parent, removeChildWindow: &*self.child];
            let _: () = msg_send![&*self.child, orderOut: std::ptr::null_mut::<AnyObject>()];
            let _: () = msg_send![&*self.child, close];
        }
    }
}

fn outset(frame: NSRect) -> NSRect {
    NSRect::new(
        NSPoint::new(
            frame.origin.x - SHADOW_MARGIN,
            frame.origin.y - SHADOW_MARGIN,
        ),
        NSSize::new(
            frame.size.width + 2. * SHADOW_MARGIN,
            frame.size.height + 2. * SHADOW_MARGIN,
        ),
    )
}

/// The pointer in gpui's global space: the primary display's top-left, y down.
/// A pin's own `NSWindow`.
pub type PinWindow = Retained<NSWindow>;

/// `NSFloatingWindowLevel`: over ordinary windows, under the save panel
/// (`NSModalPanelWindowLevel`).
pub const UNDER_PANEL_LEVEL: isize = 3;

/// Moves pin windows, with their shadow windows, to `level`.
pub fn set_levels(windows: &[PinWindow], level: isize) {
    for window in windows {
        unsafe {
            let _: () = msg_send![&**window, setLevel: level];
            let children: *mut AnyObject = msg_send![&**window, childWindows];
            if children.is_null() {
                continue;
            }
            let count: usize = msg_send![children, count];
            for index in 0..count {
                let child: *mut AnyObject = msg_send![children, objectAtIndex: index];
                let _: () = msg_send![child, setLevel: level];
            }
        }
    }
}

/// Brings Cap in front with `pin` as its key window, just before a modal
/// save panel: AppKit then opens the panel in front of the user's app, on
/// the pin's display (the key window's screen), with the keys, so Esc
/// cancels it. Returns the app that was in front, when it was another one.
pub fn front_for_panel(pin: &PinWindow) -> Option<i32> {
    unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let front: *mut AnyObject = msg_send![workspace, frontmostApplication];
        let previous = if front.is_null() {
            None
        } else {
            let pid: i32 = msg_send![front, processIdentifier];
            (u32::try_from(pid).ok() != Some(std::process::id())).then_some(pid)
        };
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
        let _: () = msg_send![&**pin, makeKeyWindow];
        previous
    }
}

/// Whether Cap is active with `pin` as its key window: activation lands a
/// runloop turn or two after [`front_for_panel`], and until then AppKit would
/// open the panel on another display.
pub fn ready_for_panel(pin: &PinWindow) -> bool {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let active: bool = msg_send![app, isActive];
        let key: bool = msg_send![&**pin, isKeyWindow];
        active && key
    }
}

/// The save panel about to run modally goes onto `pin`'s display, at the
/// same place relative to that display's centre, when AppKit opens it on
/// another one. It runs on the modal loop's first turn; a panel already on
/// the pin's display is left where AppKit put it.
pub fn put_next_panel_on_pin_display(pin: &PinWindow) {
    use objc2_foundation::{NSRunLoop, NSTimer};
    use std::ptr::NonNull;

    let target: Option<NSRect> = unsafe {
        let screen: *mut AnyObject = msg_send![&**pin, screen];
        if screen.is_null() {
            None
        } else {
            Some(msg_send![screen, visibleFrame])
        }
    };
    let Some(target) = target else {
        return;
    };
    let block = block2::RcBlock::new(move |_timer: NonNull<NSTimer>| unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let panel: *mut AnyObject = msg_send![app, modalWindow];
        // Only ever a save panel: should none open, the next modal window
        // this timer meets is someone else's.
        if panel.is_null() {
            return;
        }
        let save_panel: bool = msg_send![panel, isKindOfClass: class!(NSSavePanel)];
        if !save_panel {
            return;
        }
        let screen: *mut AnyObject = msg_send![panel, screen];
        if screen.is_null() {
            return;
        }
        let current: NSRect = msg_send![screen, visibleFrame];
        if current.origin.x == target.origin.x && current.origin.y == target.origin.y {
            return;
        }
        let frame: NSRect = msg_send![panel, frame];
        let from_centre = (
            frame.origin.x - (current.origin.x + current.size.width / 2.),
            frame.origin.y - (current.origin.y + current.size.height / 2.),
        );
        let origin = NSPoint::new(
            target.origin.x + target.size.width / 2. + from_centre.0,
            target.origin.y + target.size.height / 2. + from_centre.1,
        );
        let _: () = msg_send![panel, setFrameOrigin: origin];
    });
    let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(0., false, &block) };
    let mode = NSString::from_str("NSModalPanelRunLoopMode");
    unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, &mode) };
}

/// After the panel: the keys go back to the app [`front_for_panel`] took
/// them from.
pub fn hand_back(previous: Option<i32>) {
    /// `NSApplicationActivateIgnoringOtherApps`, an `NSUInteger`.
    const ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;
    let Some(pid) = previous else {
        return;
    };
    unsafe {
        let running: *mut AnyObject = msg_send![
            class!(NSRunningApplication),
            runningApplicationWithProcessIdentifier: pid
        ];
        if !running.is_null() {
            let _: bool = msg_send![running, activateWithOptions: ACTIVATE_IGNORING_OTHER_APPS];
        }
    }
}

/// The number of the frontmost window that would take a click at the pointer.
pub fn window_number_under_pointer() -> Option<isize> {
    unsafe {
        let location: NSPoint = msg_send![class!(NSEvent), mouseLocation];
        let number: isize = msg_send![
            class!(NSWindow),
            windowNumberAtPoint: location,
            belowWindowWithWindowNumber: 0isize
        ];
        (number > 0).then_some(number)
    }
}

fn hover_channel() -> &'static (flume::Sender<(isize, bool)>, flume::Receiver<(isize, bool)>) {
    static CHANNEL: OnceLock<(flume::Sender<(isize, bool)>, flume::Receiver<(isize, bool)>)> =
        OnceLock::new();
    CHANNEL.get_or_init(flume::unbounded)
}

/// The pointer entering (`true`) or leaving a pin, by window number.
pub fn hover_events() -> flume::Receiver<(isize, bool)> {
    hover_channel().1.clone()
}

/// An always-active tracking area over a pin's content view. AppKit then
/// reports the pointer entering and leaving the pin even when another window
/// or app has the keyboard, which gpui's own hover does not.
pub struct HoverArea {
    view: Retained<AnyObject>,
    area: Retained<AnyObject>,
}

impl HoverArea {
    pub fn attach(window: &Window) -> Option<Self> {
        const ENTERED_AND_EXITED: usize = 0x01;
        const ACTIVE_ALWAYS: usize = 0x80;
        const IN_VISIBLE_RECT: usize = 0x200;
        let native = crate::platform::ns_window(window)?;
        let owner = hover_owner()?;
        unsafe {
            let view: *mut AnyObject = msg_send![&*native, contentView];
            let view = Retained::retain(view)?;
            let area: *mut AnyObject = msg_send![class!(NSTrackingArea), alloc];
            let area: *mut AnyObject = msg_send![
                area,
                initWithRect: NSRect::new(NSPoint::new(0., 0.), NSSize::new(0., 0.)),
                options: ENTERED_AND_EXITED | ACTIVE_ALWAYS | IN_VISIBLE_RECT,
                owner: owner,
                userInfo: std::ptr::null_mut::<AnyObject>()
            ];
            let area = Retained::from_raw(area)?;
            let _: () = msg_send![&*view, addTrackingArea: &*area];
            Some(Self { view, area })
        }
    }
}

impl Drop for HoverArea {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.view, removeTrackingArea: &*self.area];
        }
    }
}

/// The tracking areas' owner: forwards enter/exit with the event's window.
fn hover_owner() -> Option<*mut AnyObject> {
    unsafe extern "C" fn entered(_receiver: *mut AnyObject, _selector: Sel, event: *mut AnyObject) {
        if event.is_null() {
            return;
        }
        let number: isize = unsafe { msg_send![event, windowNumber] };
        let _ = hover_channel().0.send((number, true));
    }
    unsafe extern "C" fn exited(_receiver: *mut AnyObject, _selector: Sel, event: *mut AnyObject) {
        if event.is_null() {
            return;
        }
        let number: isize = unsafe { msg_send![event, windowNumber] };
        let _ = hover_channel().0.send((number, false));
    }

    static OWNER: OnceLock<usize> = OnceLock::new();
    let owner = *OWNER.get_or_init(|| {
        let class = match AnyClass::get(c"CapPinHoverOwner") {
            Some(class) => class,
            None => {
                let Some(mut builder) = ClassBuilder::new(c"CapPinHoverOwner", NSObject::class())
                else {
                    return 0;
                };
                unsafe {
                    builder.add_method(
                        sel!(mouseEntered:),
                        entered as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
                    );
                    builder.add_method(
                        sel!(mouseExited:),
                        exited as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
                    );
                }
                builder.register()
            }
        };
        let object: *mut AnyObject = unsafe { msg_send![class, new] };
        object as usize
    });
    (owner != 0).then_some(owner as *mut AnyObject)
}

/// Keeps `child` (the hover bar) above `parent` and moving with it.
pub fn attach_child(parent: &PinWindow, child: &PinWindow) {
    const ABOVE: isize = 1;
    unsafe {
        let _: () = msg_send![&**parent, addChildWindow: &**child, ordered: ABOVE];
    }
}

pub fn detach_child(parent: &PinWindow, child: &PinWindow) {
    unsafe {
        let _: () = msg_send![&**parent, removeChildWindow: &**child];
    }
}

pub fn window_number(window: &PinWindow) -> isize {
    unsafe { msg_send![&**window, windowNumber] }
}

pub fn pointer() -> Option<(f32, f32)> {
    let location: NSPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
    let primary_height = scap_targets::Display::primary().logical_size()?.height();
    Some((location.x as f32, (primary_height - location.y) as f32))
}

/// The menu items' target: records the picked item's tag.
fn menu_target() -> Option<*mut AnyObject> {
    unsafe extern "C" fn pick(_receiver: *mut AnyObject, _selector: Sel, sender: *mut AnyObject) {
        if sender.is_null() {
            return;
        }
        let tag: isize = unsafe { msg_send![sender, tag] };
        PICKED.store(tag, Ordering::SeqCst);
    }

    static TARGET: OnceLock<usize> = OnceLock::new();
    let target = *TARGET.get_or_init(|| {
        let class = match AnyClass::get(c"CapPinMenuTarget") {
            Some(class) => class,
            None => {
                let Some(mut builder) = ClassBuilder::new(c"CapPinMenuTarget", NSObject::class())
                else {
                    return 0;
                };
                unsafe {
                    builder.add_method(
                        sel!(pick:),
                        pick as unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
                    );
                }
                builder.register()
            }
        };
        let instance: *mut AnyObject = unsafe { msg_send![class, new] };
        instance as usize
    });
    (target != 0).then_some(target as *mut AnyObject)
}

/// How a drag out of a pin ended.
#[derive(Debug, Clone, Copy)]
pub struct DragEnd {
    /// Another app accepted the drop.
    pub dropped: bool,
    /// ⌥ was held when it ended: the pin stays.
    pub option_held: bool,
}

fn drag_channel() -> &'static (flume::Sender<DragEnd>, flume::Receiver<DragEnd>) {
    static CHANNEL: OnceLock<(flume::Sender<DragEnd>, flume::Receiver<DragEnd>)> = OnceLock::new();
    CHANNEL.get_or_init(flume::unbounded)
}

/// Start an AppKit drag of the file at `path`, with the image itself as the
/// drag image, from the mouse-down being handled now. Returns where the end
/// of the drag is reported.
pub fn begin_image_drag(window: &Window, path: &Path) -> Option<flume::Receiver<DragEnd>> {
    let ns_window = crate::platform::ns_window(window)?;
    let source = drag_source()?;
    let (_, receiver) = drag_channel();
    // A drag that never reported its end must not close the next one's pin.
    while receiver.try_recv().is_ok() {}
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = msg_send![app, currentEvent];
        let view: *mut AnyObject = msg_send![&*ns_window, contentView];
        if event.is_null() || view.is_null() {
            return None;
        }
        let path_string = NSString::from_str(&path.to_string_lossy());
        let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*path_string];
        if url.is_null() {
            return None;
        }
        let item: *mut AnyObject = msg_send![class!(NSDraggingItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithPasteboardWriter: url];
        if item.is_null() {
            return None;
        }
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithContentsOfFile: &*path_string];
        let (contents, width, height) = if image.is_null() {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let icon: *mut AnyObject = msg_send![workspace, iconForFile: &*path_string];
            let _: () = msg_send![icon, setSize: NSSize::new(64., 64.)];
            (icon, 64., 64.)
        } else {
            let natural: NSSize = msg_send![image, size];
            let longer = natural.width.max(natural.height).max(1.);
            let scale = (DRAG_IMAGE_SIDE / longer).min(1.);
            (image, natural.width * scale, natural.height * scale)
        };
        let location: NSPoint = msg_send![event, locationInWindow];
        let point: NSPoint = msg_send![
            view,
            convertPoint: location,
            fromView: std::ptr::null_mut::<AnyObject>()
        ];
        let frame = NSRect::new(
            NSPoint::new(point.x - width / 2., point.y - height / 2.),
            NSSize::new(width, height),
        );
        let _: () = msg_send![item, setDraggingFrame: frame, contents: contents];
        if !image.is_null() {
            let _: () = msg_send![image, release];
        }
        let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: item];
        let _: () = msg_send![item, release];
        let session: *mut AnyObject = msg_send![
            view,
            beginDraggingSessionWithItems: items,
            event: event,
            source: source
        ];
        if session.is_null() {
            return None;
        }
        let _: () = msg_send![session, setAnimatesToStartingPositionsOnCancelOrFail: true];
    }
    Some(receiver.clone())
}

/// The `NSDraggingSource`: a copy out of the app, nothing inside it, and the
/// end of each drag sent down [`drag_channel`].
fn drag_source() -> Option<*mut AnyObject> {
    unsafe extern "C" fn operation_mask(
        _receiver: *mut AnyObject,
        _selector: Sel,
        _session: *mut AnyObject,
        context: isize,
    ) -> usize {
        const OUTSIDE_APPLICATION: isize = 0;
        // Copy only: offered link too, Finder drops an alias of the bundle's
        // PNG instead of the image.
        const COPY: usize = 1;
        if context == OUTSIDE_APPLICATION {
            COPY
        } else {
            0
        }
    }

    unsafe extern "C" fn ended(
        _receiver: *mut AnyObject,
        _selector: Sel,
        _session: *mut AnyObject,
        _point: NSPoint,
        operation: usize,
    ) {
        let flags: usize = unsafe { msg_send![class!(NSEvent), modifierFlags] };
        let (sender, _) = drag_channel();
        let _ = sender.send(DragEnd {
            dropped: operation != 0,
            option_held: flags & OPTION_FLAG != 0,
        });
    }

    static SOURCE: OnceLock<usize> = OnceLock::new();
    let source = *SOURCE.get_or_init(|| {
        let class = match AnyClass::get(c"CapPinDragSource") {
            Some(class) => class,
            None => {
                let Some(mut builder) = ClassBuilder::new(c"CapPinDragSource", NSObject::class())
                else {
                    return 0;
                };
                unsafe {
                    builder.add_method(
                        sel!(draggingSession:sourceOperationMaskForDraggingContext:),
                        operation_mask
                            as unsafe extern "C" fn(
                                *mut AnyObject,
                                Sel,
                                *mut AnyObject,
                                isize,
                            ) -> usize,
                    );
                    builder.add_method(
                        sel!(draggingSession:endedAtPoint:operation:),
                        ended
                            as unsafe extern "C" fn(
                                *mut AnyObject,
                                Sel,
                                *mut AnyObject,
                                NSPoint,
                                usize,
                            ),
                    );
                }
                if let Some(protocol) = AnyProtocol::get(c"NSDraggingSource") {
                    builder.add_protocol(protocol);
                }
                builder.register()
            }
        };
        let instance: *mut AnyObject = unsafe { msg_send![class, new] };
        instance as usize
    });
    (source != 0).then_some(source as *mut AnyObject)
}
