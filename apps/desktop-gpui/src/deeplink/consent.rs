use std::{cell::Cell, ptr::NonNull, rc::Rc};

use block2::RcBlock;
use gpui::AsyncApp;
use objc2::{
    MainThreadMarker, MainThreadOnly,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSApplicationWillHideNotification,
    NSBackingStoreType, NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSFloatingWindowLevel,
    NSWindow, NSWindowCollectionBehavior, NSWindowDidChangeOcclusionStateNotification,
    NSWindowSharingType, NSWindowStyleMask, NSWindowWillCloseNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSOperationQueue, NSPoint, NSRect, NSSize, NSString,
};

use crate::{
    i18n::tr,
    session::{RecordingConfirmationTicket, RecordingSession},
};

type Answer = flume::Sender<Option<bool>>;

thread_local! {
    static ACTIVE: std::cell::RefCell<Option<Answer>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn invalidate() {
    ACTIVE.with_borrow(|active| {
        if let Some(answer) = active {
            let _ = answer.try_send(None);
        }
    });
}

struct Pending;

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = ACTIVE.with_borrow_mut(Option::take);
    }
}

pub(super) async fn ask(
    command: &str,
    target: Option<&RecordingConfirmationTicket>,
    cx: &mut AsyncApp,
) -> Option<bool> {
    question(
        tr::url_api::prompt::title(),
        &tr::url_api::prompt::message(command),
        tr::url_api::prompt::deny(),
        tr::url_api::prompt::allow(),
        Some(crate::url_api::switch_revision()),
        target,
        cx,
    )
    .await
}

pub(super) async fn confirm_stop(target: &RecordingConfirmationTicket, cx: &mut AsyncApp) -> bool {
    question(
        tr::main::link_stop::title(),
        tr::main::link_stop::message(),
        tr::common::cancel(),
        tr::main::link_stop::stop(),
        None,
        Some(target),
        cx,
    )
    .await
    .unwrap_or(false)
}

async fn question(
    title: &str,
    message: &str,
    cancel: &str,
    accept: &str,
    first_use_revision: Option<u64>,
    target: Option<&RecordingConfirmationTicket>,
    cx: &mut AsyncApp,
) -> Option<bool> {
    let mtm = MainThreadMarker::new()?;
    let (answer, answered) = flume::bounded(1);
    let _pending = ACTIVE.with_borrow_mut(|active| {
        if active.is_some() {
            return None;
        }
        *active = Some(answer.clone());
        Some(Pending)
    })?;
    let _observation = if let Some(target) = target {
        let cancel = answer.clone();
        Some(cx.update(|cx| {
            let session = RecordingSession::global(cx);
            let ticket = session.read(cx).confirmation_ticket()?;
            if &ticket != target {
                return None;
            }
            Some(cx.observe(&session, move |session, cx| {
                if !session.read(cx).confirmation_is_current(&ticket) {
                    let _ = cancel.try_send(None);
                }
            }))
        })?)
    } else {
        None
    };
    crate::platform::activate_app();
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(message));
    alert.setAlertStyle(if first_use_revision.is_some() {
        NSAlertStyle::Critical
    } else {
        NSAlertStyle::Informational
    });
    let deny = alert.addButtonWithTitle(&NSString::from_str(cancel));
    let allow = alert.addButtonWithTitle(&NSString::from_str(accept));
    deny.setKeyEquivalent(&NSString::from_str("\r"));
    allow.setKeyEquivalent(&NSString::from_str(""));
    alert.layout();
    let window = alert.window();
    window.setInitialFirstResponder(Some(&deny));
    window.setSharingType(NSWindowSharingType::None);
    let sheet = Sheet::new(window, mtm);
    let _keys = Keys::install(&sheet.window, &allow, answer.clone(), mtm)?;
    let lifetime = Presentation::observe(&sheet.host, &answer, first_use_revision);
    let done = RcBlock::new(move |response: isize| {
        let _ = answer.try_send(Some(response == NSAlertSecondButtonReturn));
    });
    sheet.host.orderFront(None);
    if !sheet.host.isVisible() || sheet.host.attachedSheet().is_some() {
        return None;
    }
    alert.beginSheetModalForWindow_completionHandler(&sheet.host, Some(&done));
    if !sheet.attached() {
        return None;
    }
    sheet.window.makeKeyWindow();
    let _ = sheet.window.makeFirstResponder(Some(&deny));
    let result = answered.recv_async().await.ok()?;
    lifetime.answer(result, sheet.host.isVisible())
}

struct Presentation {
    interrupted: Rc<Cell<bool>>,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl Presentation {
    fn observe(
        host: &Retained<NSWindow>,
        answer: &Answer,
        first_use_revision: Option<u64>,
    ) -> Self {
        let interrupted = Rc::new(Cell::new(false));
        let center = NSNotificationCenter::defaultCenter();
        let queue = NSOperationQueue::mainQueue();
        let mut observers = Vec::new();
        let source: &AnyObject = host;
        for (name, object, visibility_change, on_hide) in unsafe {
            [
                (
                    NSApplicationWillHideNotification,
                    None,
                    false,
                    first_use_revision,
                ),
                (NSWindowWillCloseNotification, Some(source), false, None),
                (
                    NSWindowDidChangeOcclusionStateNotification,
                    Some(source),
                    true,
                    None,
                ),
            ]
        } {
            let closed = interrupted.clone();
            let answer = answer.clone();
            let host = host.clone();
            let handler = RcBlock::new(move |_: NonNull<NSNotification>| {
                if let Some(revision) = on_hide {
                    crate::url_api::interrupt_first_use(revision);
                }
                if !visibility_change || !host.isVisible() {
                    closed.set(true);
                    let _ = answer.try_send(None);
                }
            });
            observers.push(unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    object,
                    Some(&queue),
                    &handler,
                )
            });
        }
        Self {
            interrupted,
            observers,
        }
    }

    fn answer(&self, result: Option<bool>, visible: bool) -> Option<bool> {
        if self.interrupted.get() || !visible {
            None
        } else {
            result
        }
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in &self.observers {
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&**observer)) };
        }
    }
}

struct Sheet {
    host: Retained<NSWindow>,
    window: Retained<NSWindow>,
}

impl Sheet {
    fn new(window: Retained<NSWindow>, mtm: MainThreadMarker) -> Self {
        // The recorder hides its main window. Attaching to the controls would block local Stop.
        let host = unsafe {
            let host = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            );
            host.setReleasedWhenClosed(false);
            host
        };
        host.setHasShadow(false);
        host.setOpaque(false);
        host.setBackgroundColor(Some(&NSColor::clearColor()));
        host.setSharingType(NSWindowSharingType::None);
        host.setLevel(NSFloatingWindowLevel);
        host.setCollectionBehavior(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        host.center();
        Self { host, window }
    }

    fn attached(&self) -> bool {
        self.host
            .attachedSheet()
            .as_deref()
            .is_some_and(|sheet| std::ptr::eq(sheet, &*self.window))
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        if self.attached() {
            self.host.endSheet(&self.window);
        }
        self.host.close();
    }
}

struct Keys(Retained<AnyObject>);

impl Keys {
    fn install(
        window: &Retained<NSWindow>,
        accept: &objc2_app_kit::NSButton,
        answer: Answer,
        mtm: MainThreadMarker,
    ) -> Option<Self> {
        let window = window.clone();
        let accept = std::ptr::from_ref(accept).cast::<objc2_app_kit::NSResponder>();
        let navigation = Navigation::default();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            let key = unsafe { event.as_ref() };
            let owner = key.window(mtm);
            if owner.as_deref().map_or_else(
                || window.isKeyWindow(),
                |owner| std::ptr::eq(owner, &*window),
            ) {
                let flags = key.modifierFlags();
                let cancel = if flags.contains(NSEventModifierFlags::Command) {
                    key.charactersIgnoringModifiers()
                        .is_some_and(|chars| cancels_command(&chars.to_string()))
                } else if flags
                    .intersects(NSEventModifierFlags::Control | NSEventModifierFlags::Option)
                {
                    false
                } else {
                    let selected = window
                        .firstResponder()
                        .as_deref()
                        .is_some_and(|button| std::ptr::eq(button, accept));
                    navigation.cancels(key.keyCode(), selected, key.isARepeat())
                };
                if cancel {
                    let _ = answer.try_send(Some(false));
                    return std::ptr::null_mut();
                }
            }
            event.as_ptr()
        });
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
        }
        .map(Self)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

#[derive(Default)]
struct Navigation {
    tabbed_toward_accept: Cell<bool>,
}

impl Navigation {
    fn cancels(&self, code: u16, accept_focused: bool, repeated: bool) -> bool {
        const RETURN: u16 = 36;
        const TAB: u16 = 48;
        const SPACE: u16 = 49;
        const ESCAPE: u16 = 53;
        const KEYPAD_ENTER: u16 = 76;
        match code {
            TAB => {
                self.tabbed_toward_accept.set(!accept_focused && !repeated);
                false
            }
            SPACE => repeated || !accept_focused || !self.tabbed_toward_accept.get(),
            RETURN | KEYPAD_ENTER | ESCAPE => true,
            _ => false,
        }
    }
}

fn cancels_command(key: &str) -> bool {
    matches!(key, "." | "w")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_focus_alone_never_accepts() {
        for focused in [false, true] {
            for key in [36, 49, 53, 76] {
                assert!(Navigation::default().cancels(key, focused, false));
            }
        }
        assert!(cancels_command("."));
        assert!(cancels_command("w"));
        assert!(!cancels_command("h"));
        assert!(!cancels_command("c"));
    }

    #[test]
    fn space_requires_deliberate_focus_navigation() {
        let keys = Navigation::default();
        assert!(!keys.cancels(48, false, false));
        assert!(!keys.cancels(49, true, false));
        assert!(keys.cancels(49, true, true));
        for key in [36, 53, 76] {
            assert!(keys.cancels(key, true, false));
        }
        assert!(!keys.cancels(48, true, false));
        assert!(keys.cancels(49, true, false));
        assert!(!keys.cancels(48, false, true));
        assert!(keys.cancels(49, true, false));
    }

    #[test]
    fn disappearing_host_invalidates_even_an_already_queued_approval() {
        let presentation = Presentation {
            interrupted: Rc::new(Cell::new(false)),
            observers: Vec::new(),
        };
        assert_eq!(presentation.answer(Some(true), true), Some(true));
        assert_eq!(presentation.answer(Some(false), true), Some(false));
        assert_eq!(presentation.answer(Some(true), false), None);
        presentation.interrupted.set(true);
        assert_eq!(presentation.answer(Some(true), true), None);
    }
}
