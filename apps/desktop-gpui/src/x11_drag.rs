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

/// How a drag ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Another app took the file.
    pub dropped: bool,
    /// Alt was held as it ended.
    pub keep: bool,
}

const VERSION: u32 = 5;
const POLL: Duration = Duration::from_millis(10);
/// How long a target gets to take the file after the drop.
const FINISH_WAIT: Duration = Duration::from_secs(10);

/// One drag at a time.
static DRAGGING: AtomicBool = AtomicBool::new(false);

/// Starts dragging `path` from the press being handled now. False where
/// there is no X server to drag on (Wayland) or a drag is already running.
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

/// `path` as a `file://` URI, every byte outside the unreserved set and `/`
/// percent-encoded. `None` for a relative path.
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

/// The window a drag is talking to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    /// The XDND-aware window under the pointer.
    window: Window,
    /// Where its messages go: the window itself or its `XdndProxy`.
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
    let mut target: Option<Target> = None;
    let mut accepted = false;
    let mut waiting = false;
    let mut last_position = None;
    loop {
        while let Some(event) = connection.poll_for_event()? {
            match event {
                Event::ClientMessage(message) if message.type_ == atoms.status => {
                    let data = message.data.as_data32();
                    if target.is_some_and(|target| target.window == data[0]) {
                        accepted = data[1] & 1 == 1;
                        waiting = false;
                    }
                }
                Event::SelectionRequest(request) => {
                    serve(connection, &request, atoms, uri)?;
                }
                _ => {}
            }
        }
        let pointer = connection.query_pointer(root)?.reply()?;
        let position = (pointer.root_x, pointer.root_y);
        if !pointer.mask.contains(KeyButMask::BUTTON1) {
            let keep = pointer.mask.contains(KeyButMask::MOD1);
            let Some(current) = target else {
                return Ok(Outcome {
                    dropped: false,
                    keep,
                });
            };
            if !accepted {
                send(connection, current, atoms.leave, [source, 0, 0, 0, 0])?;
                return Ok(Outcome {
                    dropped: false,
                    keep,
                });
            }
            send(connection, current, atoms.drop, [source, 0, time, 0, 0])?;
            let dropped = finish(connection, current, atoms, uri)?;
            return Ok(Outcome { dropped, keep });
        }
        let under = find_target(connection, root, position, atoms, own_pid)?;
        if under != target {
            if let Some(old) = target {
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
            target = under;
            accepted = false;
            waiting = false;
            last_position = None;
        }
        if let Some(current) = target
            && !waiting
            && last_position != Some(position)
        {
            let at = (u32::from(position.0 as u16) << 16) | u32::from(position.1 as u16);
            send(
                connection,
                current,
                atoms.position,
                [source, 0, at, time, atoms.copy],
            )?;
            waiting = true;
            last_position = Some(position);
        }
        connection.flush()?;
        std::thread::sleep(POLL);
    }
}

/// After the drop: hands over the file as asked and waits for the target to
/// say it is done. True when it took the file.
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

/// Answers a request for the dragged data: the URI list, or which targets
/// there are. True when the file was handed over.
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

/// The XDND-aware window under `position`, walking down from the root.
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
