use gpui::{App, Bounds, Pixels, Window};

#[cfg(target_os = "macos")]
const SELECT_FONT_SIZE: f64 = 13.0;

#[cfg(target_os = "macos")]
pub fn show_select_popup(
    window: &mut Window,
    trigger_bounds: Bounds<Pixels>,
    items: &[crate::ui::MenuItem],
    on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> bool {
    mac::show_select_popup(window, trigger_bounds, items, on_select, cx)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::{Cell, RefCell};

    use gpui::{App, Bounds, Pixels, SharedString, Window};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
    use objc2::{MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSControlSize, NSControlStateValueOn, NSFont, NSFontWeightRegular, NSMenu, NSMenuItem,
        NSPopUpButtonCell, NSView,
    };
    use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::SELECT_FONT_SIZE;

    struct Pending {
        view: Retained<NSView>,
        bounds: Bounds<Pixels>,
        items: Vec<(SharedString, bool)>,
        font_family: SharedString,
        done: flume::Sender<Option<usize>>,
    }

    thread_local! {
        static TARGET: RefCell<Option<Retained<SelectMenuTarget>>> = const { RefCell::new(None) };
        static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
        static TRACKING: Cell<bool> = const { Cell::new(false) };
        static CHOSEN: Cell<Option<usize>> = const { Cell::new(None) };
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "CapSelectMenuTarget"]
        struct SelectMenuTarget;

        impl SelectMenuTarget {
            #[unsafe(method(selectItem:))]
            fn select_item(&self, sender: &NSMenuItem) {
                if let Ok(index) = usize::try_from(sender.tag()) {
                    CHOSEN.with(|chosen| chosen.set(Some(index)));
                }
            }

            #[unsafe(method(runPendingSelect:))]
            fn run_pending_select(&self, _sender: Option<&AnyObject>) {
                if let Some(pending) = PENDING.with(|slot| slot.borrow_mut().take()) {
                    track(self, pending);
                }
            }
        }

        unsafe impl NSObjectProtocol for SelectMenuTarget {}
    );

    fn target(mtm: MainThreadMarker) -> Retained<SelectMenuTarget> {
        TARGET.with(|slot| {
            slot.borrow_mut()
                .get_or_insert_with(|| unsafe { msg_send![SelectMenuTarget::alloc(mtm), init] })
                .clone()
        })
    }

    fn resolve_font(font_family: &str, size: f64) -> Retained<NSFont> {
        if !font_family.is_empty() && !font_family.starts_with('.') {
            let name = NSString::from_str(font_family);
            if let Some(font) = NSFont::fontWithName_size(&name, size) {
                return font;
            }
        }
        NSFont::systemFontOfSize_weight(size, unsafe { NSFontWeightRegular })
    }

    pub(super) fn show_select_popup(
        window: &mut Window,
        trigger_bounds: Bounds<Pixels>,
        items: &[crate::ui::MenuItem],
        on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
        cx: &mut App,
    ) -> bool {
        if cfg!(test) || items.is_empty() {
            return false;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(view) =
            HasWindowHandle::window_handle(window)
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

        if TRACKING.with(Cell::get) || PENDING.with(|slot| slot.borrow().is_some()) {
            return true;
        }

        let owned_items: Vec<(SharedString, bool)> = items
            .iter()
            .map(|item| (item.label.clone(), item.checked))
            .collect();
        let font_family = window.text_style().font_family;
        let (done, picked) = flume::bounded(1);

        PENDING.with(|slot| {
            *slot.borrow_mut() = Some(Pending {
                view,
                bounds: trigger_bounds,
                items: owned_items,
                font_family,
                done,
            });
        });

        // Schedule via a run-loop timer instead of NSOperationQueue::mainQueue so
        // NSMenu's nested tracking loop does not block main-queue GPUI frames/tasks.
        let target = target(mtm);
        unsafe {
            let _: () = msg_send![
                &*target,
                performSelector: sel!(runPendingSelect:),
                withObject: std::ptr::null::<AnyObject>(),
                afterDelay: 0.0f64,
            ];
        }

        window
            .spawn(cx, async move |cx| {
                if let Ok(Some(index)) = picked.recv_async().await {
                    let _ = cx.update(|window, cx| on_select(index, window, cx));
                }
            })
            .detach();
        true
    }

    fn track(target: &SelectMenuTarget, pending: Pending) {
        let mtm = target.mtm();
        let Pending {
            view,
            bounds,
            items,
            font_family,
            done,
        } = pending;
        if view.window().is_none() {
            let _ = done.send(None);
            return;
        }

        let font = resolve_font(&font_family, SELECT_FONT_SIZE);
        let empty = NSString::from_str("");
        let menu = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &empty);
        menu.setAutoenablesItems(false);
        unsafe {
            menu.setFont(Some(&font));
        }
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
                item.setTarget(Some(target));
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
        cell.setControlSize(NSControlSize::Regular);
        cell.setFont(Some(&font));
        cell.setUsesItemFromMenu(true);
        cell.setAltersStateOfSelectedItem(selected_index.is_some());
        cell.setMenu(Some(&menu));
        match selected_index {
            Some(index) => cell.selectItemAtIndex(index),
            None => cell.selectItem(None),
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

        CHOSEN.with(|chosen| chosen.set(None));
        TRACKING.with(|tracking| tracking.set(true));
        cell.attachPopUpWithFrame_inView(rect, &view);
        cell.performClickWithFrame_inView(rect, &view);
        cell.dismissPopUp();
        TRACKING.with(|tracking| tracking.set(false));

        let _ = done.send(CHOSEN.with(Cell::take));
    }
}

pub fn follow_row(
    shown: &[crate::ui::MenuItem],
    now: &[crate::ui::MenuItem],
    index: usize,
) -> Option<usize> {
    let picked = shown.get(index)?;
    if let Some(id) = &picked.id {
        return now.iter().position(|item| item.id.as_ref() == Some(id));
    }
    if now
        .get(index)
        .is_some_and(|item| item.id.is_none() && item.label == picked.label)
    {
        return Some(index);
    }
    let mut rows = now
        .iter()
        .enumerate()
        .filter(|(_, item)| item.id.is_none() && item.label == picked.label);
    match (rows.next(), rows.next()) {
        (Some((row, _)), None) => Some(row),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::MenuItem;

    fn items(labels: &[&str]) -> Vec<MenuItem> {
        labels
            .iter()
            .map(|label| MenuItem::new(label.to_string(), false))
            .collect()
    }

    #[test]
    fn a_pick_follows_its_label_when_the_list_changes() {
        let shown = items(&["Auto", "A", "B"]);
        assert_eq!(follow_row(&shown, &items(&["Auto", "A", "B"]), 2), Some(2));
        assert_eq!(follow_row(&shown, &items(&["Auto", "B"]), 2), Some(1));
        assert_eq!(follow_row(&shown, &items(&["Auto", "B"]), 1), None);
        assert_eq!(follow_row(&shown, &items(&["Auto", "A", "A"]), 1), Some(1));
        assert_eq!(follow_row(&shown, &items(&["A", "Auto", "A"]), 1), None);
    }

    #[test]
    fn a_pick_with_an_id_follows_the_id_not_the_label() {
        let shown = vec![
            MenuItem::new("Automatic", false).id("microphone:auto"),
            MenuItem::new("Automatic", false).id("microphone:named:Automatic"),
            MenuItem::new("Old title", false).id("template:1"),
            MenuItem::new("Shared", false).id("template:2"),
            MenuItem::new("Shared", false).id("template:3"),
        ];
        let now = vec![
            MenuItem::new("Automatic", false).id("microphone:auto"),
            MenuItem::new("New title", false).id("template:1"),
            MenuItem::new("Shared", false).id("template:3"),
        ];
        assert_eq!(follow_row(&shown, &now, 0), Some(0));
        assert_eq!(follow_row(&shown, &now, 1), None);
        assert_eq!(follow_row(&shown, &now, 2), Some(1));
        assert_eq!(follow_row(&shown, &now, 3), None);
        assert_eq!(follow_row(&shown, &now, 4), Some(2));
    }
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
