use gpui::{App, Bounds, Pixels, Window};

#[cfg(target_os = "macos")]
pub fn show_select_popup(
    window: &mut Window,
    trigger_bounds: Bounds<Pixels>,
    items: &[crate::ui::MenuItem],
    on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> bool {
    use std::cell::{Cell, RefCell};

    use block2::RcBlock;
    use gpui::SharedString;
    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{NSControlStateValueOn, NSMenu, NSMenuItem, NSPopUpButtonCell, NSView};
    use objc2_foundation::{MainThreadMarker, NSOperationQueue, NSPoint, NSRect, NSSize, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    struct TargetIvars {
        chosen: Cell<Option<usize>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "CapSelectMenuTarget"]
        #[ivars = TargetIvars]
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

    if items.is_empty() || MainThreadMarker::new().is_none() {
        return false;
    }

    let Some(view) = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::AppKit(appkit) => unsafe {
                Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>())
            },
            _ => None,
        })
    else {
        return false;
    };

    let owned_items: Vec<(SharedString, bool)> = items
        .iter()
        .map(|item| (item.label.clone(), item.checked))
        .collect();
    let window_cx = window.to_async(cx);
    let payload = RefCell::new(Some((
        view,
        window_cx,
        owned_items,
        trigger_bounds,
        on_select,
    )));

    // Defer outside GPUI's event handler so NSMenu's modal tracking loop never
    // re-enters while GPUI's AppCell is mutably borrowed.
    let block = RcBlock::new(move || {
        let Some((view, mut window_cx, items, bounds, on_select)) = payload.borrow_mut().take()
        else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if view.window().is_none() {
            return;
        }

        let target: Retained<SelectMenuTarget> = {
            let this = SelectMenuTarget::alloc(mtm).set_ivars(TargetIvars {
                chosen: Cell::new(None),
            });
            unsafe { msg_send![super(this), init] }
        };
        let empty = NSString::from_str("");
        let menu = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &empty);
        menu.setAutoenablesItems(false);
        menu.setMinimumWidth(bounds.size.width.to_f64());

        let mut selected_index = None;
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
                selected_index.get_or_insert(tag);
            }
            menu.addItem(&item);
        }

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

        let (x, y, w, h) = (
            bounds.origin.x.to_f64(),
            bounds.origin.y.to_f64(),
            bounds.size.width.to_f64(),
            bounds.size.height.to_f64(),
        );
        let y = if view.isFlipped() {
            y
        } else {
            view.bounds().size.height - y - h
        };
        let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        cell.attachPopUpWithFrame_inView(rect, &view);
        cell.performClickWithFrame_inView(rect, &view);
        cell.dismissPopUp();

        if let Some(index) = target.ivars().chosen.get() {
            let _ = window_cx.update(|window, cx| on_select(index, window, cx));
        }
    });

    unsafe {
        NSOperationQueue::mainQueue().addOperationWithBlock(&block);
    }
    true
}

#[cfg(not(target_os = "macos"))]
pub fn show_select_popup(
    _window: &mut Window,
    _trigger_bounds: Bounds<Pixels>,
    _items: &[crate::ui::MenuItem],
    _on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
    _cx: &mut App,
) -> bool {
    false
}
