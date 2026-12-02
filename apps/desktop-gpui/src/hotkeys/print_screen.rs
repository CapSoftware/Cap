use std::{
    cell::RefCell,
    io,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use global_hotkey::{
    GlobalHotKeyEvent, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
            VK_SNAPSHOT,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_UP, MSG,
            PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
            WH_KEYBOARD_LL, WM_QUIT,
        },
    },
};

use super::{HotkeyEvent, HotkeySource};

pub(super) struct Bindings {
    events: flume::Sender<HotkeyEvent>,
    hook: Option<Hook>,
}

impl Bindings {
    pub(super) fn new(events: flume::Sender<HotkeyEvent>) -> Self {
        Self { events, hook: None }
    }

    pub(super) fn register(&mut self, modifiers: Modifiers) -> io::Result<()> {
        let bit = combo_bit(modifiers);
        if let Some(hook) = &self.hook {
            hook.combos.fetch_or(bit, Ordering::Relaxed);
        } else {
            self.hook = Some(Hook::start(bit, self.events.clone())?);
        }
        Ok(())
    }

    pub(super) fn unregister(&mut self, modifiers: Modifiers) {
        if let Some(hook) = &self.hook {
            let bit = combo_bit(modifiers);
            let previous = hook.combos.fetch_and(!bit, Ordering::Relaxed);
            if previous & !bit == 0 {
                self.clear();
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.hook = None;
    }
}

struct Hook {
    combos: Arc<AtomicU16>,
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl Hook {
    fn start(first_combo: u16, events: flume::Sender<HotkeyEvent>) -> io::Result<Self> {
        let combos = Arc::new(AtomicU16::new(first_combo));
        let listener = Listener {
            combos: combos.clone(),
            events,
            press: Press::default(),
        };
        let (ready, started) = mpsc::sync_channel(0);
        // A blocked UI thread can make Windows silently remove a low-level hook.
        let worker = thread::Builder::new()
            .name("cap-print-screen".into())
            .spawn(move || run_hook(listener, ready))?;
        match started.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                combos,
                thread_id,
                worker: Some(worker),
            }),
            result => {
                worker.join().ok();
                Err(match result {
                    Ok(Err(error)) => error,
                    _ => io::Error::other("Print Screen hook exited during setup"),
                })
            }
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.combos.store(0, Ordering::Relaxed);
        let Some(worker) = self.worker.take() else {
            return;
        };
        if !worker.is_finished()
            && unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } == 0
            && !worker.is_finished()
        {
            tracing::warn!(error = %io::Error::last_os_error(), "could not stop the Print Screen worker");
            return;
        }
        worker.join().ok();
    }
}

struct Listener {
    combos: Arc<AtomicU16>,
    events: flume::Sender<HotkeyEvent>,
    press: Press,
}

thread_local! {
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

fn run_hook(listener: Listener, ready: mpsc::SyncSender<io::Result<u32>>) {
    let mut message = std::mem::MaybeUninit::<MSG>::uninit();
    unsafe { PeekMessageW(message.as_mut_ptr(), null_mut(), 0, 0, PM_NOREMOVE) };
    LISTENER.with(|slot| *slot.borrow_mut() = Some(listener));
    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(on_key),
            GetModuleHandleW(std::ptr::null()),
            0,
        )
    };
    if hook.is_null() {
        ready.send(Err(io::Error::last_os_error())).ok();
        return;
    }
    if ready.send(Ok(unsafe { GetCurrentThreadId() })).is_ok() {
        while unsafe { GetMessageW(message.as_mut_ptr(), null_mut(), 0, 0) } > 0 {}
    }
    unsafe { UnhookWindowsHookEx(hook) };
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let key = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if key.vkCode == u32::from(VK_SNAPSHOT) {
            let consumed = LISTENER.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some(listener) = slot.as_mut() else {
                    return false;
                };
                let modifiers = current_modifiers(key.flags);
                let bound = listener.combos.load(Ordering::Relaxed) & combo_bit(modifiers) != 0;
                match listener.press.update(key.flags & LLKHF_UP != 0, bound) {
                    Decision::Pass => false,
                    Decision::Consume => true,
                    Decision::Trigger => {
                        let event = GlobalHotKeyEvent {
                            id: HotKey::new(Some(modifiers), Code::PrintScreen).id(),
                            state: HotKeyState::Pressed,
                        };
                        listener
                            .events
                            .try_send((event, Instant::now(), HotkeySource::PrintScreenHook))
                            .is_ok()
                    }
                }
            });
            if consumed {
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

fn current_modifiers(flags: u32) -> Modifiers {
    fn down(key: VIRTUAL_KEY) -> bool {
        unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
    }

    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, down(VK_SHIFT));
    modifiers.set(Modifiers::CONTROL, down(VK_CONTROL));
    modifiers.set(Modifiers::ALT, down(VK_MENU) || flags & LLKHF_ALTDOWN != 0);
    modifiers.set(Modifiers::SUPER, down(VK_LWIN) || down(VK_RWIN));
    modifiers
}

fn combo_bit(modifiers: Modifiers) -> u16 {
    let index = u32::from(modifiers.contains(Modifiers::SHIFT))
        | (u32::from(modifiers.contains(Modifiers::CONTROL)) << 1)
        | (u32::from(modifiers.contains(Modifiers::ALT)) << 2)
        | (u32::from(modifiers.intersects(Modifiers::SUPER | Modifiers::META)) << 3);
    1 << index
}

#[derive(Default)]
enum Press {
    #[default]
    Up,
    Passed,
    Consumed,
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Pass,
    Consume,
    Trigger,
}

impl Press {
    fn update(&mut self, release: bool, bound: bool) -> Decision {
        if release {
            return match std::mem::take(self) {
                // Windows can deliver Print Screen as a release without a down event.
                Self::Up if bound => Decision::Trigger,
                Self::Consumed => Decision::Consume,
                _ => Decision::Pass,
            };
        }
        match self {
            Self::Up if bound => {
                *self = Self::Consumed;
                Decision::Trigger
            }
            Self::Up => {
                *self = Self::Passed;
                Decision::Pass
            }
            Self::Passed => Decision::Pass,
            Self::Consumed => Decision::Consume,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Decision, Modifiers, Press, combo_bit};

    #[test]
    fn release_only_print_screen_triggers_a_matching_binding() {
        let mut press = Press::default();
        assert_eq!(press.update(true, false), Decision::Pass);
        assert_eq!(press.update(true, true), Decision::Trigger);
    }

    #[test]
    fn press_repeat_and_release_only_trigger_once() {
        let mut press = Press::default();
        assert_eq!(press.update(false, true), Decision::Trigger);
        assert_eq!(press.update(false, true), Decision::Consume);
        assert_eq!(press.update(true, false), Decision::Consume);
        assert_eq!(press.update(false, true), Decision::Trigger);
    }

    #[test]
    fn a_passed_press_does_not_trigger_if_modifiers_change_before_release() {
        let mut press = Press::default();
        assert_eq!(press.update(false, false), Decision::Pass);
        assert_eq!(press.update(true, true), Decision::Pass);
        assert_ne!(combo_bit(Modifiers::SHIFT), combo_bit(Modifiers::empty()));
    }
}
