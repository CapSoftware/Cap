//! What the X server says about the pointer and the keyboard right now, for
//! the screenshot pickers: where the pointer is before it moves, and which
//! keys are held as a capture is taken. A picker overlay can miss a key
//! pressed before it opened, or one pressed while another window has focus
//! (the self-timer lets clicks through).
//!
//! One connection is opened on first use and kept. On Wayland the X server
//! (XWayland) only sees its own clients, so every answer is `None` there.

use std::sync::Mutex;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, KeyButMask, Keycode, Window,
};
use x11rb::rust_connection::RustConnection;

struct Server {
    connection: RustConnection,
    root: Window,
    /// The compositing manager's selection on this screen, `_NET_WM_CM_S<n>`.
    compositor: Option<x11rb::protocol::xproto::Atom>,
    xfixes: bool,
    escape: Option<Keycode>,
    space: Option<Keycode>,
    enter: Option<Keycode>,
}

/// `None` inside once a connection failed: it is not retried.
static SERVER: Mutex<Option<Option<Server>>> = Mutex::new(None);

const XK_ESCAPE: u32 = 0xff1b;
const XK_SPACE: u32 = 0x0020;
const XK_RETURN: u32 = 0xff0d;

fn with_server<T>(query: impl FnOnce(&Server) -> Option<T>) -> Option<T> {
    if cap_recording::screenshot::uses_wayland_portal() {
        return None;
    }
    let mut server = SERVER.lock().ok()?;
    let server = server.get_or_insert_with(connect);
    query(server.as_ref()?)
}

fn connect() -> Option<Server> {
    let (connection, screen) = x11rb::connect(None)
        .map_err(|error| tracing::debug!(%error, "x11 query: no X server"))
        .ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    let escape = keycode_for(&connection, XK_ESCAPE);
    let space = keycode_for(&connection, XK_SPACE);
    let enter = keycode_for(&connection, XK_RETURN);
    let compositor = connection
        .intern_atom(false, format!("_NET_WM_CM_S{screen}").as_bytes())
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.atom);
    // XFIXES rejects every request from a client that has not asked for its
    // version first.
    let xfixes = {
        use x11rb::protocol::xfixes::ConnectionExt as _;
        connection
            .xfixes_query_version(5, 0)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some()
    };
    Some(Server {
        connection,
        root,
        compositor,
        xfixes,
        escape,
        space,
        enter,
    })
}

pub(crate) fn keycode_for(connection: &RustConnection, keysym: u32) -> Option<Keycode> {
    let setup = connection.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let mapping = connection
        .get_keyboard_mapping(min, max - min + 1)
        .ok()?
        .reply()
        .ok()?;
    keycode_in(&mapping.keysyms, mapping.keysyms_per_keycode, min, keysym)
}

/// The first keycode whose keysyms include `keysym`, from a keyboard mapping
/// that starts at `min` with `per` keysyms a keycode.
fn keycode_in(keysyms: &[u32], per: u8, min: Keycode, keysym: u32) -> Option<Keycode> {
    if per == 0 {
        return None;
    }
    keysyms
        .chunks(per as usize)
        .position(|syms| syms.contains(&keysym))
        .and_then(|index| u8::try_from(index).ok())
        .and_then(|index| min.checked_add(index))
}

fn query_pointer() -> Option<(i16, i16, KeyButMask)> {
    with_server(|server| {
        let reply = server
            .connection
            .query_pointer(server.root)
            .ok()?
            .reply()
            .ok()?;
        Some((reply.root_x, reply.root_y, reply.mask))
    })
}

/// The root window's size in pixels: the whole X screen, every monitor.
pub fn root_size() -> Option<(u32, u32)> {
    with_server(|server| {
        let reply = server
            .connection
            .get_geometry(server.root)
            .ok()?
            .reply()
            .ok()?;
        Some((u32::from(reply.width), u32::from(reply.height)))
    })
}

/// The window manager's work area on the current desktop, in root window
/// pixels as `(x, y, width, height)`: the X screen less its panels and
/// docks. `None` when no window manager says.
pub fn work_area() -> Option<(i32, i32, u32, u32)> {
    with_server(|server| {
        let connection = &server.connection;
        let atom = |name: &[u8]| {
            connection
                .intern_atom(true, name)
                .ok()?
                .reply()
                .ok()
                .map(|reply| reply.atom)
                .filter(|atom| *atom != x11rb::NONE)
        };
        let cardinals = |name: &[u8]| {
            let reply = connection
                .get_property(false, server.root, atom(name)?, AtomEnum::CARDINAL, 0, 1024)
                .ok()?
                .reply()
                .ok()?;
            Some(reply.value32()?.collect::<Vec<u32>>())
        };
        let desktop = cardinals(b"_NET_CURRENT_DESKTOP")
            .and_then(|values| values.first().copied())
            .unwrap_or(0);
        work_area_of(&cardinals(b"_NET_WORKAREA")?, desktop)
    })
}

/// `desktop`'s rectangle in a `_NET_WORKAREA` value, four cardinals a
/// desktop; the first desktop's when `desktop` has none.
fn work_area_of(values: &[u32], desktop: u32) -> Option<(i32, i32, u32, u32)> {
    let mut areas = values.chunks_exact(4);
    let area = areas
        .clone()
        .nth(desktop as usize)
        .or_else(|| areas.next())?;
    Some((area[0] as i32, area[1] as i32, area[2], area[3])).filter(|area| area.2 > 0 && area.3 > 0)
}

/// In root window pixels.
pub fn pointer() -> Option<(f64, f64)> {
    query_pointer().map(|(x, y, _)| (f64::from(x), f64::from(y)))
}

/// Where an override-redirect window is and its size, in root window pixels.
/// `None` for a window that a window manager places, which moves through the
/// manager.
pub fn unmanaged_window_frame(window: Window) -> Option<(i32, i32, u32, u32)> {
    with_server(|server| window_frame_on(&server.connection, server.root, window))
}

fn window_frame_on(
    connection: &RustConnection,
    root: Window,
    window: Window,
) -> Option<(i32, i32, u32, u32)> {
    let attributes = connection
        .get_window_attributes(window)
        .ok()?
        .reply()
        .ok()?;
    if !attributes.override_redirect {
        return None;
    }
    let geometry = connection.get_geometry(window).ok()?.reply().ok()?;
    let at = connection
        .translate_coordinates(window, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    Some((
        i32::from(at.dst_x),
        i32::from(at.dst_y),
        u32::from(geometry.width),
        u32::from(geometry.height),
    ))
}

/// Puts an override-redirect window's origin at `origin`, in root window
/// pixels. No window manager moves these windows.
pub fn move_unmanaged_window(window: Window, origin: (i32, i32)) -> bool {
    with_server(|server| move_window_on(&server.connection, window, origin)).is_some()
}

fn move_window_on(connection: &RustConnection, window: Window, origin: (i32, i32)) -> Option<()> {
    connection
        .configure_window(window, &ConfigureWindowAux::new().x(origin.0).y(origin.1))
        .ok()?;
    connection.flush().ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

impl Held {
    pub fn from_mask(mask: KeyButMask) -> Self {
        Self {
            shift: mask.contains(KeyButMask::SHIFT),
            control: mask.contains(KeyButMask::CONTROL),
            // Mod1 is Alt on every common keymap.
            alt: mask.contains(KeyButMask::MOD1),
        }
    }
}

/// The primary button, as the X server has it: a release outside the
/// window that took the press reaches no element there.
pub fn primary_button_down() -> Option<bool> {
    query_pointer().map(|(_, _, mask)| mask.contains(KeyButMask::BUTTON1))
}

/// Whether any of the three main buttons is down, with the pointer where
/// it is (root window pixels).
pub fn buttons() -> Option<(bool, (f64, f64))> {
    query_pointer().map(|(x, y, mask)| {
        let down = mask.intersects(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3);
        (down, (f64::from(x), f64::from(y)))
    })
}

pub fn held() -> Option<Held> {
    query_pointer().map(|(_, _, mask)| Held::from_mask(mask))
}

/// Whichever window has the keyboard.
pub fn escape_held() -> bool {
    held_key(|server| server.escape)
}

/// Whichever window has the keyboard.
pub fn space_held() -> bool {
    held_key(|server| server.space)
}

/// Return, whichever window has the keyboard.
pub fn enter_held() -> bool {
    held_key(|server| server.enter)
}

fn held_key(key: impl FnOnce(&Server) -> Option<Keycode>) -> bool {
    with_server(|server| {
        let keycode = key(server)?;
        let keys = server.connection.query_keymap().ok()?.reply().ok()?.keys;
        Some(key_down(&keys, keycode))
    })
    .unwrap_or(false)
}

pub fn cursor_image() -> Option<x11rb::protocol::xfixes::GetCursorImageReply> {
    use x11rb::protocol::xfixes::ConnectionExt as _;
    with_server(|server| {
        if !server.xfixes {
            return None;
        }
        server
            .connection
            .xfixes_get_cursor_image()
            .ok()?
            .reply()
            .ok()
    })
}

/// Whether a compositing manager runs on this X screen. Without one, a
/// window's transparent parts are not see-through: a picker over the live
/// screen would hide it.
pub fn compositing() -> bool {
    with_server(|server| {
        let atom = server.compositor?;
        let owner = server
            .connection
            .get_selection_owner(atom)
            .ok()?
            .reply()
            .ok()?
            .owner;
        Some(owner != x11rb::NONE)
    })
    .unwrap_or(true)
}

fn key_down(keys: &[u8; 32], keycode: Keycode) -> bool {
    keys[usize::from(keycode / 8)] & (1 << (keycode % 8)) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mask_names_the_held_modifiers() {
        assert_eq!(Held::from_mask(KeyButMask::default()), Held::default());
        let held = Held::from_mask(KeyButMask::SHIFT | KeyButMask::CONTROL);
        assert!(held.shift && held.control && !held.alt);
        let held = Held::from_mask(KeyButMask::MOD1 | KeyButMask::BUTTON1 | KeyButMask::LOCK);
        assert_eq!(
            held,
            Held {
                alt: true,
                ..Held::default()
            }
        );
    }

    #[test]
    fn the_work_area_is_the_current_desktops() {
        let values = [0, 0, 1920, 1050, 0, 32, 1920, 1048];
        assert_eq!(work_area_of(&values, 0), Some((0, 0, 1920, 1050)));
        assert_eq!(work_area_of(&values, 1), Some((0, 32, 1920, 1048)));
        // A desktop past the list falls back to the first.
        assert_eq!(work_area_of(&values, 5), Some((0, 0, 1920, 1050)));
        assert_eq!(work_area_of(&[0, 0, 1920], 0), None);
        assert_eq!(work_area_of(&[0, 0, 0, 1050], 0), None);
    }

    #[test]
    fn a_keysym_is_found_by_its_keycode() {
        // Keycodes 8, 9, 10 with two keysyms each; Escape on 9's second.
        let keysyms = [0x61, 0x41, 0x62, XK_ESCAPE, 0x63, 0x43];
        assert_eq!(keycode_in(&keysyms, 2, 8, XK_ESCAPE), Some(9));
        assert_eq!(keycode_in(&keysyms, 2, 8, 0x41), Some(8));
        assert_eq!(keycode_in(&keysyms, 2, 8, 0xffff), None);
        assert_eq!(keycode_in(&keysyms, 0, 8, XK_ESCAPE), None);
    }

    /// Needs an X server; CI runs the Linux tests under `xvfb-run`.
    #[test]
    fn an_override_redirect_window_moves_through_the_x_server() {
        use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

        let (connection, screen) = x11rb::connect(None).expect("an X server (xvfb-run)");
        let root = connection.setup().roots[screen].root;
        let open = |override_redirect: bool| {
            let id = connection.generate_id().unwrap();
            connection
                .create_window(
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    id,
                    root,
                    40,
                    50,
                    100,
                    80,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    x11rb::COPY_FROM_PARENT,
                    &CreateWindowAux::new().override_redirect(u32::from(override_redirect)),
                )
                .unwrap()
                .check()
                .unwrap();
            connection.map_window(id).unwrap().check().unwrap();
            id
        };
        let bubble = open(true);
        let managed = open(false);

        // Through this test's own connection: the shared one stays closed
        // when the test inherits a Wayland session's environment.
        assert_eq!(
            window_frame_on(&connection, root, bubble),
            Some((40, 50, 100, 80))
        );
        // A managed window keeps moving through its window manager.
        assert_eq!(window_frame_on(&connection, root, managed), None);
        assert_eq!(move_window_on(&connection, bubble, (340, 250)), Some(()));
        assert_eq!(
            window_frame_on(&connection, root, bubble),
            Some((340, 250, 100, 80))
        );
        let at = connection
            .translate_coordinates(bubble, root, 0, 0)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!((at.dst_x, at.dst_y), (340, 250));
    }

    #[test]
    fn a_keycode_reads_its_bit() {
        let mut keys = [0u8; 32];
        keys[1] = 0b0000_0010; // keycode 9
        assert!(key_down(&keys, 9));
        assert!(!key_down(&keys, 8));
        keys[31] = 0x80; // keycode 255
        assert!(key_down(&keys, 255));
    }
}
