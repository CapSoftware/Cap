use std::cell::{Cell, RefCell};

use block2::RcBlock;
use gpui::{App, Bounds, Pixels, Point, Window};
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSControlStateValueOn, NSMenu, NSMenuItem, NSPopUpButtonCell, NSView};
use objc2_foundation::{MainThreadMarker, NSOperationQueue, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::PopupAnchor;

fn gpui_view(window: &Window) -> Option<Retained<NSView>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }
}

fn to_appkit_rect(view: &NSView, bounds: Bounds<Pixels>) -> NSRect {
    let x = bounds.origin.x.to_f64();
    let y = bounds.origin.y.to_f64();
    let w = bounds.size.width.to_f64();
    let h = bounds.size.height.to_f64();
    if view.isFlipped() {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    } else {
        let view_height = view.bounds().size.height;
        NSRect::new(NSPoint::new(x, view_height - y - h), NSSize::new(w, h))
    }
}

fn to_appkit_point(view: &NSView, pos: Point<Pixels>) -> NSPoint {
    let x = pos.x.to_f64();
    let y = pos.y.to_f64();
    if view.isFlipped() {
        NSPoint::new(x, y)
    } else {
        let view_height = view.bounds().size.height;
        NSPoint::new(x, view_height - y)
    }
}

struct SelectMenuTargetIvars {
    chosen: Cell<Option<usize>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CapSelectMenuTarget"]
    #[ivars = SelectMenuTargetIvars]
    struct SelectMenuTarget;

    impl SelectMenuTarget {
        #[unsafe(method(selectItem:))]
        fn select_item(&self, sender: &NSMenuItem) {
            if let Ok(index) = usize::try_from(sender.tag()) {
                self.ivars().chosen.set(Some(index));
            }
        }
    }
);

impl SelectMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SelectMenuTargetIvars {
            chosen: Cell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }
}

pub fn show_select_popup(
    window: &mut Window,
    anchor: PopupAnchor,
    items: &[crate::ui::MenuItem],
    on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Some(view) = gpui_view(window) else {
        return false;
    };
    let owned_items: Vec<(String, bool)> = items
        .iter()
        .map(|item| (item.label.to_string(), item.checked))
        .collect();
    let window_cx = window.to_async(cx);
    let payload = RefCell::new(Some((view, window_cx, owned_items, anchor, on_select)));

    // Defer outside GPUI's click handler so NSMenu's modal tracking loop never
    // re-enters while GPUI's AppCell is mutably borrowed.
    let block = RcBlock::new(move || {
        let Some((view, mut window_cx, items, anchor, on_select)) = payload.borrow_mut().take()
        else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if view.window().is_none() {
            return;
        }

        let target = SelectMenuTarget::new(mtm);
        let menu = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
        menu.setAutoenablesItems(false);

        let empty = NSString::from_str("");
        let mut positioning_item: Option<Retained<NSMenuItem>> = None;
        let mut selected_index: Option<isize> = None;

        for (index, (label, checked)) in items.iter().enumerate() {
            let Ok(tag) = isize::try_from(index) else {
                break;
            };
            let title = NSString::from_str(label);
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc::<NSMenuItem>(),
                    &title,
                    Some(sel!(selectItem:)),
                    &empty,
                )
            };
            unsafe {
                item.setTarget(Some(target.as_ref()));
            }
            item.setTag(tag);
            item.setEnabled(true);
            if *checked {
                item.setState(NSControlStateValueOn);
                if positioning_item.is_none() {
                    positioning_item = Some(item.clone());
                    selected_index = Some(tag);
                }
            }
            menu.addItem(&item);
        }

        match anchor {
            PopupAnchor::Trigger(bounds) => {
                menu.setMinimumWidth(bounds.size.width.to_f64());
                let cell = NSPopUpButtonCell::initTextCell_pullsDown(
                    mtm.alloc::<NSPopUpButtonCell>(),
                    &empty,
                    false,
                );
                cell.setBordered(false);
                cell.setTransparent(true);
                cell.setUsesItemFromMenu(true);
                cell.setAltersStateOfSelectedItem(true);
                cell.setMenu(Some(&menu));
                if let Some(index) = selected_index {
                    cell.selectItemAtIndex(index);
                }
                let rect = to_appkit_rect(&view, bounds);
                cell.attachPopUpWithFrame_inView(rect, &view);
                cell.performClickWithFrame_inView(rect, &view);
                cell.dismissPopUp();
            }
            PopupAnchor::Point(pos) => {
                let location = to_appkit_point(&view, pos);
                menu.popUpMenuPositioningItem_atLocation_inView(
                    positioning_item.as_deref(),
                    location,
                    Some(&view),
                );
            }
        }

        if let Some(index) = target.ivars().chosen.get() {
            let _ = window_cx.update(|window, cx| on_select(index, window, cx));
        }
    });

    unsafe {
        NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
    true
}
