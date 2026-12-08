//! Global Escape and Return on X11, for the pickers.
//!
//! macOS holds both as Carbon hot keys while a picker or a capture is up
//! (`escape_hotkey` in `platform.rs`), so they work whichever app has the
//! keyboard. Here the same keys are a passive grab on the root window, held
//! only while the keyboard focus is outside Cap. With one of Cap's windows
//! focused nothing is grabbed: the key reaches that window as it always did,
//! so its own handlers (menus, popovers, area drags) see it first.
//!
//! One worker thread, alive only while a key is wanted, owns its own X
//! connection and every grab. The X server
//! drops a client's grabs when its connection closes, so a crash or kill gives
//! the keys back to the desktop. On Wayland nothing is grabbed: XWayland would
//! only see its own apps.

use std::sync::Mutex;
use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, EventMask, GrabMode, InputFocus, KeyPressEvent, Keycode,
    ModMask, Window,
};
use x11rb::rust_connection::RustConnection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Return,
}

impl Key {
    const ALL: [Key; 2] = [Key::Escape, Key::Return];

    fn keysym(self) -> u32 {
        match self {
            Key::Escape => 0xff1b,
            Key::Return => 0xff0d,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How often the worker reads presses and checks where the focus is while a
/// key is wanted: global-hotkey polls its own X11 grabs at the same pace.
const TICK: Duration = Duration::from_millis(50);

/// The key is taken bare and with Caps Lock or Num Lock on (Num Lock is Mod2
/// on every common layout), as Carbon takes it whatever the lock keys say.
fn locks() -> [ModMask; 4] {
    [
        ModMask::from(0u16),
        ModMask::LOCK,
        ModMask::M2,
        ModMask::LOCK | ModMask::M2,
    ]
}

static PRESSES: Mutex<[Option<flume::Sender<()>>; 2]> = Mutex::new([None, None]);
static WORKER: Mutex<Option<flume::Sender<(Key, bool)>>> = Mutex::new(None);

/// Presses of `key` while it is wanted. Each call replaces the last stream.
pub fn events(key: Key) -> flume::Receiver<()> {
    let (tx, rx) = flume::unbounded();
    if let Ok(mut presses) = PRESSES.lock() {
        presses[key.index()] = Some(tx);
    }
    rx
}

/// Want `key` (a picker or capture is up) or give it back. Idempotent, and
/// cheap: the worker does the X work.
pub fn set_wanted(key: Key, wanted: bool) {
    if cap_recording::screenshot::uses_wayland_portal() {
        return;
    }
    let Ok(mut worker) = WORKER.lock() else {
        return;
    };
    if worker.is_none() {
        if !wanted {
            return;
        }
        let (tx, rx) = flume::unbounded();
        let spawned = std::thread::Builder::new()
            .name("cap-x11-keys".into())
            .spawn(move || run(rx));
        if let Err(error) = spawned {
            tracing::warn!(%error, "no global Escape or Return: the key thread did not start");
            return;
        }
        *worker = Some(tx);
    }
    // A worker that found no X server has exited; the next want tries again.
    if worker
        .as_ref()
        .is_some_and(|tx| tx.send((key, wanted)).is_err())
    {
        *worker = None;
    }
}

fn run(commands: flume::Receiver<(Key, bool)>) {
    let Some(mut grabs) = Grabs::connect() else {
        return;
    };
    let mut wanted = [false; 2];
    loop {
        let command = match commands.recv_timeout(TICK) {
            Ok(command) => Some(command),
            Err(flume::RecvTimeoutError::Timeout) => None,
            Err(flume::RecvTimeoutError::Disconnected) => return,
        };
        for (key, on) in command.into_iter().chain(commands.try_iter()) {
            wanted[key.index()] = on;
        }
        let synced = grabs.sync(wanted, |key| {
            if let Ok(presses) = PRESSES.lock()
                && let Some(tx) = &presses[key.index()]
            {
                let _ = tx.send(());
            }
        });
        if let Err(error) = synced {
            tracing::warn!(%error, "global Escape and Return: lost the X server");
            return;
        }
        // Nothing wanted: every grab is gone (the round trip makes sure the
        // server has let go), so the thread and its connection end until the
        // next picker. A want that arrived meanwhile keeps it running.
        if !wanted.contains(&true) && grabs.round_trip().is_ok() {
            let Ok(mut worker) = WORKER.lock() else {
                return;
            };
            if commands.is_empty() {
                *worker = None;
                return;
            }
        }
    }
}

pub(super) struct Grabs {
    connection: RustConnection,
    root: Window,
    net_wm_pid: Atom,
    pid: u32,
    keycodes: [Option<Keycode>; 2],
    held: [bool; 2],
    /// The last release of a grabbed key: X's auto-repeat sends a release and
    /// a press with the same time, and Carbon reports a held key once.
    last_release: Option<(Keycode, u32)>,
    /// The last focus window and whether it is Cap's. A window's owner never
    /// changes, and gpui names it before the window can take the focus.
    focus: Option<(Window, bool)>,
}

impl Grabs {
    pub(super) fn connect() -> Option<Self> {
        let (connection, screen) = x11rb::connect(None)
            .map_err(|error| tracing::debug!(%error, "global Escape and Return: no X server"))
            .ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        let net_wm_pid = connection
            .intern_atom(false, b"_NET_WM_PID")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let keycodes = Key::ALL.map(|key| crate::x11_query::keycode_for(&connection, key.keysym()));
        Some(Self {
            connection,
            root,
            net_wm_pid,
            pid: std::process::id(),
            keycodes,
            held: [false; 2],
            last_release: None,
            focus: None,
        })
    }

    /// Route the presses that came in, then hold exactly the wanted keys
    /// while the focus is outside Cap. The focus can come back to Cap between
    /// two checks while the grab is still held: a key taken then goes on to
    /// Cap's focused window, so a menu or popover there closes first, as it
    /// does when nothing is grabbed.
    pub(super) fn sync(
        &mut self,
        wanted: [bool; 2],
        mut pressed: impl FnMut(Key),
    ) -> Result<(), ConnectionError> {
        let mut events = Vec::new();
        while let Some(event) = self.connection.poll_for_event()? {
            events.push(event);
        }
        let cap_focus = if wanted.contains(&true) || !events.is_empty() {
            self.cap_focus()?
        } else {
            None
        };
        for event in events {
            match event {
                Event::KeyPress(press) => {
                    let repeat = self.last_release == Some((press.detail, press.time));
                    if let Some(window) = cap_focus {
                        self.forward(window, press, EventMask::KEY_PRESS)?;
                    } else if let Some(key) = self.key_for(press.detail)
                        && !repeat
                    {
                        pressed(key);
                    }
                }
                Event::KeyRelease(release) => {
                    self.last_release = Some((release.detail, release.time));
                    if let Some(window) = cap_focus {
                        self.forward(window, release, EventMask::KEY_RELEASE)?;
                    }
                }
                _ => {}
            }
        }
        let outside = wanted.contains(&true) && cap_focus.is_none();
        for key in Key::ALL {
            let hold = wanted[key.index()] && outside;
            if hold != self.held[key.index()] {
                if hold {
                    self.grab(key)?;
                } else {
                    self.ungrab(key)?;
                }
                self.held[key.index()] = hold;
            }
        }
        self.connection.flush()
    }

    fn forward(
        &self,
        window: Window,
        mut event: KeyPressEvent,
        mask: EventMask,
    ) -> Result<(), ConnectionError> {
        event.event = window;
        event.child = x11rb::NONE;
        self.connection.send_event(false, window, mask, event)?;
        Ok(())
    }

    fn round_trip(&self) -> Result<(), ReplyError> {
        self.connection.get_input_focus()?.reply().map(drop)
    }

    fn key_for(&self, keycode: Keycode) -> Option<Key> {
        Key::ALL
            .into_iter()
            .find(|key| self.keycodes[key.index()] == Some(keycode))
    }

    fn grab(&self, key: Key) -> Result<(), ConnectionError> {
        let Some(keycode) = self.keycodes[key.index()] else {
            return Ok(());
        };
        for modifiers in locks() {
            let grabbed = self
                .connection
                .grab_key(
                    false,
                    self.root,
                    modifiers,
                    keycode,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .check();
            match grabbed {
                Ok(()) => {}
                Err(ReplyError::ConnectionError(error)) => return Err(error),
                // Another app holds this key: it keeps it, as on macOS.
                Err(ReplyError::X11Error(error)) => {
                    tracing::warn!(?key, ?error, "global key unavailable");
                }
            }
        }
        tracing::info!(?key, "global key grabbed");
        Ok(())
    }

    fn ungrab(&self, key: Key) -> Result<(), ConnectionError> {
        let Some(keycode) = self.keycodes[key.index()] else {
            return Ok(());
        };
        for modifiers in locks() {
            self.connection.ungrab_key(keycode, self.root, modifiers)?;
        }
        tracing::info!(?key, "global key released");
        Ok(())
    }

    fn cap_focus(&mut self) -> Result<Option<Window>, ConnectionError> {
        let focus = match self.connection.get_input_focus()?.reply() {
            Ok(reply) => reply.focus,
            Err(ReplyError::ConnectionError(error)) => return Err(error),
            Err(ReplyError::X11Error(_)) => return Ok(None),
        };
        let cap = match self.focus {
            Some((window, cap)) if window == focus => cap,
            _ => {
                let cap = self.is_cap(focus)?;
                self.focus = Some((focus, cap));
                cap
            }
        };
        Ok(cap.then_some(focus))
    }

    /// Follows the focus window up to the first ancestor that names a
    /// process: the window manager's frame does not, the client does.
    fn is_cap(&self, focus: Window) -> Result<bool, ConnectionError> {
        let mut window = focus;
        for _ in 0..8 {
            if window == u32::from(InputFocus::NONE)
                || window == u32::from(InputFocus::POINTER_ROOT)
                || window == self.root
            {
                return Ok(false);
            }
            if let Some(pid) = self.window_pid(window)? {
                return Ok(pid == self.pid);
            }
            window = match self.connection.query_tree(window)?.reply() {
                Ok(tree) => tree.parent,
                Err(ReplyError::ConnectionError(error)) => return Err(error),
                Err(ReplyError::X11Error(_)) => return Ok(false),
            };
        }
        Ok(false)
    }

    fn window_pid(&self, window: Window) -> Result<Option<u32>, ConnectionError> {
        let reply = self
            .connection
            .get_property(false, window, self.net_wm_pid, AtomEnum::CARDINAL, 0, 1)?
            .reply();
        match reply {
            Ok(property) => Ok(property.value32().and_then(|mut values| values.next())),
            Err(ReplyError::ConnectionError(error)) => Err(error),
            Err(ReplyError::X11Error(_)) => Ok(None),
        }
    }
}

#[cfg(test)]
#[path = "x11_key_grab_tests.rs"]
mod tests;
