//! A select's open list on macOS is the system's own pop-up menu.
//!
//! An invisible `NSPopUpButton` is placed over the trigger and clicked, so
//! AppKit positions the menu (checked row over the value, nudged on screen),
//! draws it and tracks it: material, highlight, type-to-select, scroll arrows
//! and VoiceOver all come from the system.
//!
//! Menu tracking runs a nested run loop. It is started from a run loop timer,
//! never from inside a gpui event handler or a gpui task: inside a handler the
//! app is borrowed, and inside a main-queue block the nested loop would not
//! drain the main queue, which stops gpui's frames and tasks while the menu is
//! open. From a timer the main queue keeps draining, so windows keep painting
//! and recordings keep running. The pick crosses back through a channel and is
//! applied by a gpui task with a clean borrow, as `tray.rs` does.

use gpui::{App, Bounds, Context, Pixels, SharedString, Window};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeEntry {
    Item {
        label: SharedString,
        checked: bool,
        enabled: bool,
    },
    Separator,
}

impl From<&super::MenuItem> for NativeEntry {
    fn from(item: &super::MenuItem) -> Self {
        Self::Item {
            label: item.label.clone(),
            checked: item.checked,
            enabled: true,
        }
    }
}

/// Opens the system menu for a select whose AppKit frame is `frame` (see
/// [`crate::ui::Select`]), and calls `on_pick` with the chosen row's index.
/// Returns `false` where there is no system menu, so the caller opens its
/// drawn one.
pub fn pop_up(
    frame: Bounds<Pixels>,
    entries: Vec<NativeEntry>,
    window: &mut Window,
    cx: &mut App,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::pop_up(frame, entries, window, cx, on_pick)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (frame, entries, window, cx, on_pick);
        false
    }
}

/// [`pop_up`] for the plain `MenuItem` lists the selects build. A list with
/// shortcut hints stays drawn: the system menu rows here carry no hints.
pub fn pop_up_items(
    frame: Bounds<Pixels>,
    items: &[super::MenuItem],
    window: &mut Window,
    cx: &mut App,
    on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> bool {
    let Some(entries) = native_entries(items) else {
        return false;
    };
    pop_up(frame, entries, window, cx, on_pick)
}

fn native_entries(items: &[super::MenuItem]) -> Option<Vec<NativeEntry>> {
    if items.iter().any(|item| item.keys.is_some()) {
        return None;
    }
    Some(items.iter().map(NativeEntry::from).collect())
}

/// A view's pick handler for a select whose list can change while the system
/// menu is open (devices come and go, a sweep finishes): the pick goes to the
/// row that was shown, wherever it is now, and is dropped when it is gone.
pub fn follow_row<V, Now, Pick>(
    shown: &[super::MenuItem],
    items_now: Now,
    on_pick: Pick,
) -> impl Fn(&mut V, &usize, &mut Window, &mut Context<V>) + 'static + use<V, Now, Pick>
where
    V: 'static,
    Now: Fn(&V) -> Vec<super::MenuItem> + 'static,
    Pick: Fn(&mut V, usize, &mut Window, &mut Context<V>) + 'static,
{
    let shown: Vec<SharedString> = shown.iter().map(|item| item.label.clone()).collect();
    move |view, index, window, cx| {
        if let Some(index) = picked_row(&shown, &items_now(view), *index) {
            on_pick(view, index, window, cx);
        }
    }
}

fn picked_row(shown: &[SharedString], now: &[super::MenuItem], index: usize) -> Option<usize> {
    let label = shown.get(index)?;
    if now.get(index).is_some_and(|item| &item.label == label) {
        return Some(index);
    }
    let mut rows = now
        .iter()
        .enumerate()
        .filter(|(_, item)| &item.label == label);
    match (rows.next(), rows.next()) {
        (Some((row, _)), None) => Some(row),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::MenuItem;

    fn shown(labels: &[&str]) -> Vec<SharedString> {
        labels
            .iter()
            .map(|label| SharedString::from(label.to_string()))
            .collect()
    }

    fn now(labels: &[&str]) -> Vec<MenuItem> {
        labels
            .iter()
            .map(|label| MenuItem::new(label.to_string(), false))
            .collect()
    }

    #[test]
    fn rows_with_shortcut_hints_stay_in_the_drawn_menu() {
        assert_eq!(
            native_entries(&now(&["Auto", "Wide"])).map(|rows| rows.len()),
            Some(2)
        );
        let hinted = vec![
            MenuItem::new("Copy", false).keys("\u{21e7}\u{2318}C"),
            MenuItem::new("Pin", false),
        ];
        assert_eq!(native_entries(&hinted), None);
    }

    #[test]
    fn a_pick_keeps_its_row_when_the_list_is_unchanged() {
        let labels = ["Auto", "Desk Mic", "Headset"];
        assert_eq!(picked_row(&shown(&labels), &now(&labels), 2), Some(2));
    }

    #[test]
    fn a_pick_follows_its_row_when_rows_are_added_or_removed() {
        let before = shown(&["Auto", "Desk Mic", "Headset"]);
        assert_eq!(
            picked_row(
                &before,
                &now(&["Auto", "AirPods", "Desk Mic", "Headset"]),
                2
            ),
            Some(3)
        );
        assert_eq!(picked_row(&before, &now(&["Auto", "Headset"]), 2), Some(1));
    }

    #[test]
    fn a_pick_whose_row_is_gone_or_ambiguous_is_dropped() {
        let before = shown(&["Auto", "Desk Mic", "Headset"]);
        assert_eq!(picked_row(&before, &now(&["Auto", "Headset"]), 1), None);
        assert_eq!(
            picked_row(&before, &now(&["Auto", "Mic", "Desk Mic", "Desk Mic"]), 1),
            None
        );
        assert_eq!(picked_row(&before, &now(&[]), 0), None);
        assert_eq!(picked_row(&before, &now(&["Auto"]), 7), None);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::{Cell, RefCell};

    use gpui::{App, Bounds, Pixels, Window};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol};
    use objc2::{MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSControlSize, NSControlStateValueOn, NSFont, NSMenu, NSMenuItem, NSPopUpButton, NSView,
    };
    use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::NativeEntry;

    struct Pending {
        view: Retained<NSView>,
        frame: Bounds<Pixels>,
        entries: Vec<NativeEntry>,
        done: flume::Sender<Option<usize>>,
    }

    thread_local! {
        static TARGET: RefCell<Option<Retained<SelectTarget>>> = const { RefCell::new(None) };
        static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
        static TRACKING: Cell<bool> = const { Cell::new(false) };
        static PICKED: Cell<Option<isize>> = const { Cell::new(None) };
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; this class has no ivars or Drop.
        #[unsafe(super(objc2::runtime::NSObject))]
        #[name = "CapGpuiSelectTarget"]
        #[thread_kind = MainThreadOnly]
        struct SelectTarget;

        impl SelectTarget {
            #[unsafe(method(capSelectPick:))]
            fn pick(&self, sender: &NSPopUpButton) {
                PICKED.with(|picked| picked.set(Some(sender.indexOfSelectedItem())));
            }

            #[unsafe(method(capSelectRun:))]
            fn run(&self, _sender: Option<&AnyObject>) {
                if let Some(pending) = PENDING.with(|p| p.borrow_mut().take()) {
                    track(self, pending);
                }
            }
        }

        unsafe impl NSObjectProtocol for SelectTarget {}
    );

    fn target(mtm: MainThreadMarker) -> Retained<SelectTarget> {
        TARGET.with(|cell| {
            cell.borrow_mut()
                .get_or_insert_with(|| unsafe { msg_send![SelectTarget::alloc(mtm), init] })
                .clone()
        })
    }

    fn ns_view(window: &Window) -> Option<Retained<NSView>> {
        if cfg!(test) {
            return None;
        }
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let view = appkit.ns_view.as_ptr() as *mut NSView;
        // The view lives as long as the gpui window, and we are inside a live `&Window`.
        unsafe { Retained::retain(view) }
    }

    pub(super) fn pop_up(
        frame: Bounds<Pixels>,
        entries: Vec<NativeEntry>,
        window: &mut Window,
        cx: &mut App,
        on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(view) = ns_view(window) else {
            return false;
        };
        if TRACKING.with(Cell::get) || PENDING.with(|p| p.borrow().is_some()) {
            return true;
        }
        let (done, picked) = flume::bounded(1);
        PENDING.with(|p| {
            *p.borrow_mut() = Some(Pending {
                view,
                frame,
                entries,
                done,
            })
        });
        let target = target(mtm);
        unsafe {
            let _: () = msg_send![
                &*target,
                performSelector: sel!(capSelectRun:),
                withObject: std::ptr::null::<AnyObject>(),
                afterDelay: 0.0f64,
            ];
        }
        window
            .spawn(cx, async move |cx| {
                if let Ok(Some(index)) = picked.recv_async().await {
                    cx.update(|window, cx| on_pick(&index, window, cx)).ok();
                }
            })
            .detach();
        true
    }

    fn build_menu(
        entries: &[NativeEntry],
        mtm: MainThreadMarker,
    ) -> (Retained<NSMenu>, Option<usize>) {
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let mut checked = None;
        for (index, entry) in entries.iter().enumerate() {
            let item = match entry {
                NativeEntry::Separator => NSMenuItem::separatorItem(mtm),
                NativeEntry::Item {
                    label,
                    checked: is_checked,
                    enabled,
                } => {
                    let item = NSMenuItem::new(mtm);
                    item.setTitle(&NSString::from_str(label));
                    item.setEnabled(*enabled);
                    if *is_checked {
                        item.setState(NSControlStateValueOn);
                        checked.get_or_insert(index);
                    }
                    item
                }
            };
            item.setTag(index as isize);
            menu.addItem(&item);
        }
        (menu, checked)
    }

    fn track(target: &SelectTarget, pending: Pending) {
        let mtm = target.mtm();
        let Pending {
            view,
            frame,
            entries,
            done,
        } = pending;
        let Some(ns_window) = view.window() else {
            done.send(None).ok();
            return;
        };
        let (menu, checked) = build_menu(&entries, mtm);
        let height = view.bounds().size.height;
        let top = f64::from(f32::from(frame.origin.y));
        let rect = NSRect::new(
            NSPoint::new(
                f64::from(f32::from(frame.origin.x)),
                if view.isFlipped() {
                    top
                } else {
                    height - top - f64::from(f32::from(frame.size.height))
                },
            ),
            NSSize::new(
                f64::from(f32::from(frame.size.width)),
                f64::from(f32::from(frame.size.height)),
            ),
        );

        let button = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), rect, false);
        button.setControlSize(NSControlSize::Regular);
        button.setFont(Some(&NSFont::systemFontOfSize(NSFont::systemFontSize())));
        button.setMenu(Some(&menu));
        match checked {
            Some(index) => button.selectItemAtIndex(index as isize),
            None => button.selectItem(None),
        }
        button.setAlphaValue(0.0);
        button.setRefusesFirstResponder(true);
        unsafe {
            button.setTarget(Some(target));
            button.setAction(Some(sel!(capSelectPick:)));
        }

        let responder = ns_window.firstResponder();
        PICKED.with(|picked| picked.set(None));
        TRACKING.with(|tracking| tracking.set(true));
        view.addSubview(&button);
        unsafe { button.performClick(None) };
        button.removeFromSuperview();
        TRACKING.with(|tracking| tracking.set(false));
        if let Some(responder) = responder
            && ns_window.firstResponder().as_ref().map(Retained::as_ptr)
                != Some(Retained::as_ptr(&responder))
        {
            ns_window.makeFirstResponder(Some(&responder));
        }

        let picked = PICKED
            .with(Cell::take)
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| matches!(entries.get(*index), Some(NativeEntry::Item { .. })));
        done.send(picked).ok();
    }
}
