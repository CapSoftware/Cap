//! Dragging a file out of Cap on X11: the sending side of the XDND protocol
//! (freedesktop.org XDND, version 5). The file goes as a `text/uri-list`,
//! which file managers copy and browsers take as an upload.
//!
//! The press that starts the drag is held by gpui's window (an X11 implicit
//! grab), so nothing here grabs the pointer: the drag follows the pointer and
//! the primary button as the X server reports them, and talks to whichever
//! window under the pointer speaks XDND. It runs on its own thread with its
//! own connection, and reports how it ended once the target is done with the
//! file (or the button came up anywhere else).

use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use x11rb::{
    connection::Connection as _,
    protocol::{
        Event,
        xproto::{
            Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask,
            KeyButMask, PropMode, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, Timestamp, Window,
            WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub dropped: bool,
    /// Alt held as it ended keeps a card that was dragged out.
    pub keep: bool,
}

const VERSION: u32 = 5;
const POLL: Duration = Duration::from_millis(10);
const STATUS_WAIT: Duration = Duration::from_millis(500);
const FINISH_WAIT: Duration = Duration::from_secs(10);

static DRAGGING: AtomicBool = AtomicBool::new(false);

/// Called from the press being handled now. False on Wayland, or while
/// another drag runs.
pub fn start(path: &Path, done: impl FnOnce(Outcome) + Send + 'static) -> bool {
    if cap_recording::screenshot::uses_wayland_portal() {
        return false;
    }
    let Some(uri) = file_uri(path) else {
        return false;
    };
    if DRAGGING.swap(true, Ordering::AcqRel) {
        return false;
    }
    tracing::info!(%uri, "file drag started");
    let spawned = std::thread::Builder::new()
        .name("x11-drag".into())
        .spawn(move || {
            let outcome = match run(&uri) {
                Ok(outcome) => outcome,
                Err(error) => {
                    tracing::warn!(%error, "file drag failed");
                    Outcome {
                        dropped: false,
                        keep: false,
                    }
                }
            };
            DRAGGING.store(false, Ordering::Release);
            tracing::info!(?outcome, "file drag ended");
            done(outcome);
        });
    if spawned.is_err() {
        DRAGGING.store(false, Ordering::Release);
        return false;
    }
    true
}

pub fn file_uri(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    use std::os::unix::ffi::OsStrExt as _;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(uri)
}

struct Atoms {
    aware: Atom,
    proxy: Atom,
    selection: Atom,
    enter: Atom,
    position: Atom,
    status: Atom,
    leave: Atom,
    drop: Atom,
    finished: Atom,
    copy: Atom,
    type_list: Atom,
    uri_list: Atom,
    targets: Atom,
    pid: Atom,
}

impl Atoms {
    fn new(connection: &RustConnection) -> anyhow::Result<Self> {
        let atom = |name: &[u8]| -> anyhow::Result<Atom> {
            Ok(connection.intern_atom(false, name)?.reply()?.atom)
        };
        Ok(Self {
            aware: atom(b"XdndAware")?,
            proxy: atom(b"XdndProxy")?,
            selection: atom(b"XdndSelection")?,
            enter: atom(b"XdndEnter")?,
            position: atom(b"XdndPosition")?,
            status: atom(b"XdndStatus")?,
            leave: atom(b"XdndLeave")?,
            drop: atom(b"XdndDrop")?,
            finished: atom(b"XdndFinished")?,
            copy: atom(b"XdndActionCopy")?,
            type_list: atom(b"XdndTypeList")?,
            uri_list: atom(b"text/uri-list")?,
            targets: atom(b"TARGETS")?,
            pid: atom(b"_NET_WM_PID")?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    window: Window,
    /// The window's `XdndProxy`, or the window itself.
    send_to: Window,
    version: u32,
}

fn run(uri: &str) -> anyhow::Result<Outcome> {
    let (connection, screen) = x11rb::connect(None)?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .map(|screen| screen.root)
        .ok_or_else(|| anyhow::anyhow!("no X screen"))?;
    let atoms = Atoms::new(&connection)?;
    let source = connection.generate_id()?;
    connection
        .create_window(
            0,
            source,
            root,
            -10,
            -10,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
    let result = drag(&connection, root, source, &atoms, uri);
    let _ = connection.destroy_window(source);
    let _ = connection.flush();
    result
}

fn drag(
    connection: &RustConnection,
    root: Window,
    source: Window,
    atoms: &Atoms,
    uri: &str,
) -> anyhow::Result<Outcome> {
    connection
        .change_property32(
            PropMode::REPLACE,
            source,
            atoms.type_list,
            AtomEnum::ATOM,
            &[atoms.uri_list],
        )?
        .check()?;
    let time = server_time(connection, source)?;
    connection
        .set_selection_owner(source, atoms.selection, time)?
        .check()?;
    let own_pid = std::process::id();
    let mut tracking = Tracking::default();
    loop {
        tracking.read_events(connection, atoms, uri)?;
        let pointer = connection.query_pointer(root)?.reply()?;
        let position = (pointer.root_x, pointer.root_y);
        let under = find_target(connection, root, position, atoms, own_pid)?;
        tracking.retarget(connection, source, under, atoms)?;
        if !pointer.mask.contains(KeyButMask::BUTTON1) {
            let keep = pointer.mask.contains(KeyButMask::MOD1);
            // The pointer can leave a window between polls: the drop goes to
            // where the button came up, on that window's answer for there.
            tracking.settle(connection, source, position, time, atoms, uri)?;
            let target = tracking.target;
            let dropped = match (release(target.map(|target| target.window), tracking.status), target) {
                (Release::Drop, Some(target)) => {
                    send(connection, target, atoms.drop, [source, 0, time, 0, 0])?;
                    finish(connection, target, atoms, uri)?
                }
                (Release::Leave, Some(target)) => {
                    send(connection, target, atoms.leave, [source, 0, 0, 0, 0])?;
                    connection.flush()?;
                    false
                }
                _ => false,
            };
            return Ok(Outcome { dropped, keep });
        }
        if !tracking.waiting {
            tracking.send_position(connection, source, position, time, atoms)?;
        }
        connection.flush()?;
        std::thread::sleep(POLL);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Release {
    Drop,
    Leave,
    Nothing,
}

/// `target` is the window under the release point; `status` the last answer
/// to a position, which only counts when it is that window's answer for
/// the release point.
fn release(target: Option<Window>, status: Option<(Window, bool)>) -> Release {
    match target {
        None => Release::Nothing,
        Some(window) if status == Some((window, true)) => Release::Drop,
        Some(_) => Release::Leave,
    }
}

#[derive(Default)]
struct Tracking {
    target: Option<Target>,
    /// The target's answer to the last position sent; `None` while it is
    /// pending.
    status: Option<(Window, bool)>,
    waiting: bool,
    last_position: Option<(i16, i16)>,
}

impl Tracking {
    fn read_events(
        &mut self,
        connection: &RustConnection,
        atoms: &Atoms,
        uri: &str,
    ) -> anyhow::Result<()> {
        while let Some(event) = connection.poll_for_event()? {
            match event {
                Event::ClientMessage(message) if message.type_ == atoms.status => {
                    let data = message.data.as_data32();
                    if self.target.is_some_and(|target| target.window == data[0]) {
                        self.status = Some((data[0], data[1] & 1 == 1));
                        self.waiting = false;
                    }
                }
                Event::SelectionRequest(request) => {
                    serve(connection, &request, atoms, uri)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn retarget(
        &mut self,
        connection: &RustConnection,
        source: Window,
        under: Option<Target>,
        atoms: &Atoms,
    ) -> anyhow::Result<()> {
        if under == self.target {
            return Ok(());
        }
        if let Some(old) = self.target {
            send(connection, old, atoms.leave, [source, 0, 0, 0, 0])?;
        }
        if let Some(new) = under {
            let version = new.version.min(VERSION);
            send(
                connection,
                new,
                atoms.enter,
                [source, version << 24, atoms.uri_list, 0, 0],
            )?;
        }
        *self = Self {
            target: under,
            ..Self::default()
        };
        Ok(())
    }

    fn send_position(
        &mut self,
        connection: &RustConnection,
        source: Window,
        position: (i16, i16),
        time: Timestamp,
        atoms: &Atoms,
    ) -> anyhow::Result<()> {
        let Some(target) = self.target else {
            return Ok(());
        };
        if self.last_position == Some(position) {
            return Ok(());
        }
        let at = (u32::from(position.0 as u16) << 16) | u32::from(position.1 as u16);
        send(
            connection,
            target,
            atoms.position,
            [source, 0, at, time, atoms.copy],
        )?;
        self.status = None;
        self.waiting = true;
        self.last_position = Some(position);
        Ok(())
    }

    /// Brings the target's answer up to `position`: the one still owed, then
    /// a position sent for where the pointer is now, each waited for.
    fn settle(
        &mut self,
        connection: &RustConnection,
        source: Window,
        position: (i16, i16),
        time: Timestamp,
        atoms: &Atoms,
        uri: &str,
    ) -> anyhow::Result<()> {
        self.wait_for_status(connection, atoms, uri)?;
        self.send_position(connection, source, position, time, atoms)?;
        connection.flush()?;
        self.wait_for_status(connection, atoms, uri)
    }

    fn wait_for_status(
        &mut self,
        connection: &RustConnection,
        atoms: &Atoms,
        uri: &str,
    ) -> anyhow::Result<()> {
        let started = Instant::now();
        while self.waiting && started.elapsed() < STATUS_WAIT {
            self.read_events(connection, atoms, uri)?;
            if self.waiting {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }
}

fn finish(
    connection: &RustConnection,
    target: Target,
    atoms: &Atoms,
    uri: &str,
) -> anyhow::Result<bool> {
    connection.flush()?;
    let started = Instant::now();
    let mut served = false;
    while started.elapsed() < FINISH_WAIT {
        while let Some(event) = connection.poll_for_event()? {
            match event {
                Event::SelectionRequest(request) => {
                    served |= serve(connection, &request, atoms, uri)?;
                }
                Event::ClientMessage(message)
                    if message.type_ == atoms.finished
                        && message.data.as_data32()[0] == target.window =>
                {
                    let data = message.data.as_data32();
                    // Version 5 says whether it was taken; earlier ones only
                    // that it is over.
                    let taken = if target.version >= 5 {
                        data[1] & 1 == 1
                    } else {
                        served
                    };
                    return Ok(taken);
                }
                _ => {}
            }
        }
        std::thread::sleep(POLL);
    }
    tracing::warn!("file drag: the drop target never finished");
    Ok(served)
}

/// True when the file was handed over.
fn serve(
    connection: &RustConnection,
    request: &x11rb::protocol::xproto::SelectionRequestEvent,
    atoms: &Atoms,
    uri: &str,
) -> anyhow::Result<bool> {
    let property = if request.property == x11rb::NONE {
        request.target
    } else {
        request.property
    };
    let mut handed = false;
    let property = if request.selection != atoms.selection {
        x11rb::NONE
    } else if request.target == atoms.uri_list {
        let list = format!("{uri}\r\n");
        connection.change_property8(
            PropMode::REPLACE,
            request.requestor,
            property,
            atoms.uri_list,
            list.as_bytes(),
        )?;
        handed = true;
        property
    } else if request.target == atoms.targets {
        connection.change_property32(
            PropMode::REPLACE,
            request.requestor,
            property,
            AtomEnum::ATOM,
            &[atoms.targets, atoms.uri_list],
        )?;
        property
    } else {
        x11rb::NONE
    };
    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: request.target,
        property,
    };
    connection.send_event(false, request.requestor, EventMask::NO_EVENT, notify)?;
    connection.flush()?;
    Ok(handed)
}

fn send(
    connection: &RustConnection,
    target: Target,
    kind: Atom,
    data: [u32; 5],
) -> anyhow::Result<()> {
    let message = ClientMessageEvent::new(32, target.window, kind, data);
    connection.send_event(false, target.send_to, EventMask::NO_EVENT, message)?;
    Ok(())
}

/// A server timestamp, from a property change on our own window: what the
/// selection and the drop are stamped with.
fn server_time(connection: &RustConnection, window: Window) -> anyhow::Result<Timestamp> {
    connection.change_property8(
        PropMode::APPEND,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        &[],
    )?;
    connection.flush()?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        if let Some(Event::PropertyNotify(notify)) = connection.poll_for_event()?
            && notify.window == window
        {
            return Ok(notify.time);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(x11rb::CURRENT_TIME)
}

/// Cap's own windows are passed over: a drag out of Cap is for another app.
fn find_target(
    connection: &RustConnection,
    root: Window,
    position: (i16, i16),
    atoms: &Atoms,
    own_pid: u32,
) -> anyhow::Result<Option<Target>> {
    let mut window = root;
    loop {
        let reply = connection
            .translate_coordinates(root, window, position.0, position.1)?
            .reply()?;
        let child = reply.child;
        if child == x11rb::NONE {
            return Ok(None);
        }
        window = child;
        let aware = connection
            .get_property(false, window, atoms.aware, AtomEnum::ATOM, 0, 1)?
            .reply()?;
        let Some(version) = aware.value32().and_then(|mut value| value.next()) else {
            continue;
        };
        if window_pid(connection, window, atoms)? == Some(own_pid) {
            return Ok(None);
        }
        let proxy = connection
            .get_property(false, window, atoms.proxy, AtomEnum::WINDOW, 0, 1)?
            .reply()?;
        let send_to = proxy
            .value32()
            .and_then(|mut value| value.next())
            .filter(|proxy| *proxy != x11rb::NONE)
            .unwrap_or(window);
        return Ok(Some(Target {
            window,
            send_to,
            version,
        }));
    }
}

fn window_pid(
    connection: &RustConnection,
    window: Window,
    atoms: &Atoms,
) -> anyhow::Result<Option<u32>> {
    let reply = connection
        .get_property(false, window, atoms.pid, AtomEnum::CARDINAL, 0, 1)?
        .reply()?;
    Ok(reply.value32().and_then(|mut value| value.next()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_drops_only_on_the_window_under_it_that_accepted() {
        let (files, desktop_window) = (0x0100_0001, 0x0200_0001);
        // Over Files, which accepted the last position: the file goes there.
        assert_eq!(release(Some(files), Some((files, true))), Release::Drop);
        // Let go over a window that refused, or before it answered.
        assert_eq!(release(Some(files), Some((files, false))), Release::Leave);
        assert_eq!(release(Some(files), None), Release::Leave);
        // Moved off Files onto another window that takes drops: Files'
        // earlier yes does not count there.
        assert_eq!(release(Some(desktop_window), Some((files, true))), Release::Leave);
        // Let go where nothing takes drops (the desktop): no drop at all.
        assert_eq!(release(None, Some((files, true))), Release::Nothing);
    }

    #[test]
    fn a_path_becomes_a_percent_encoded_file_uri() {
        assert_eq!(
            file_uri(Path::new("/home/me/Cap 2026-12-05 at 01.59.32.png")).as_deref(),
            Some("file:///home/me/Cap%202026-12-05%20at%2001.59.32.png")
        );
        assert_eq!(
            file_uri(Path::new("/tmp/a#b%c/é.png")).as_deref(),
            Some("file:///tmp/a%23b%25c/%C3%A9.png")
        );
        assert_eq!(file_uri(Path::new("relative.png")), None);
    }
}
