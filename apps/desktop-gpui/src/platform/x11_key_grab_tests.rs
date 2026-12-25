use std::sync::Mutex;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, InputFocus, ModMask,
    PropMode, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{Grabs, Key};

/// The tests share one X server and one keyboard.
static X: Mutex<()> = Mutex::new(());

struct OtherApp {
    connection: RustConnection,
    root: Window,
    window: Window,
}

impl OtherApp {
    /// `None` without an X server (CI runs these under Xvfb).
    fn open() -> Option<Self> {
        if std::env::var_os("DISPLAY").is_none() {
            eprintln!("no DISPLAY: skipped");
            return None;
        }
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id().ok()?;
        connection
            .create_window(
                0,
                window,
                root,
                0,
                0,
                200,
                200,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new()
                    .override_redirect(1)
                    .event_mask(EventMask::KEY_PRESS),
            )
            .ok()?;
        connection.map_window(window).ok()?;
        connection.sync().ok()?;
        let app = Self {
            connection,
            root,
            window,
        };
        app.focus();
        Some(app)
    }

    fn focus(&self) {
        self.connection
            .set_input_focus(InputFocus::POINTER_ROOT, self.window, 0u32)
            .unwrap();
        self.connection.sync().unwrap();
    }

    /// Name this process as the window's owner, as gpui does for Cap's.
    fn claim_for_this_process(&self) {
        let pid_atom = self
            .connection
            .intern_atom(false, b"_NET_WM_PID")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        self.connection
            .change_property32(
                PropMode::REPLACE,
                self.window,
                pid_atom,
                AtomEnum::CARDINAL,
                &[std::process::id()],
            )
            .unwrap();
        self.connection.sync().unwrap();
    }

    fn escape_keycode(&self) -> u8 {
        crate::x11_query::keycode_for(&self.connection, 0xff1b).unwrap()
    }

    fn press_escape(&self) {
        let keycode = self.escape_keycode();
        for kind in [2u8, 3u8] {
            self.connection
                .xtest_fake_input(kind, keycode, 0, self.root, 0, 0, 0)
                .unwrap();
        }
        self.connection.sync().unwrap();
    }

    fn escape_presses_seen(&self) -> usize {
        let keycode = self.escape_keycode();
        let mut seen = 0;
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            while let Some(event) = self.connection.poll_for_event().unwrap() {
                if let Event::KeyPress(press) = event
                    && press.detail == keycode
                {
                    seen += 1;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        seen
    }

    /// Whether a third client could take a bare Escape on the root window
    /// now, which the X server refuses while another client holds it.
    fn escape_is_free(&self) -> bool {
        let (probe, _) = x11rb::connect(None).unwrap();
        let keycode = self.escape_keycode();
        let free = probe
            .grab_key(
                false,
                self.root,
                ModMask::from(0u16),
                keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .unwrap()
            .check()
            .is_ok();
        // Let go before returning, so the probe never takes a press.
        probe
            .ungrab_key(keycode, self.root, ModMask::from(0u16))
            .unwrap();
        probe.sync().unwrap();
        free
    }
}

fn sync_for(grabs: &mut Grabs, wanted: [bool; 2], window: Duration) -> usize {
    let mut taken = 0;
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        grabs
            .sync(wanted, |key| {
                assert_eq!(key, Key::Escape);
                taken += 1;
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    taken
}

#[test]
fn escape_is_taken_from_another_app_only_while_wanted() {
    let _x = X.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(app) = OtherApp::open() else {
        return;
    };
    let mut grabs = Grabs::connect().unwrap();

    sync_for(&mut grabs, [true, false], Duration::from_millis(50));
    app.press_escape();
    assert_eq!(
        sync_for(&mut grabs, [true, false], Duration::from_millis(200)),
        1
    );
    assert_eq!(
        app.escape_presses_seen(),
        0,
        "the other app saw a taken Escape"
    );

    sync_for(&mut grabs, [false, false], Duration::from_millis(50));
    assert!(
        app.escape_is_free(),
        "Escape still held after it was given back"
    );
    app.press_escape();
    assert_eq!(
        sync_for(&mut grabs, [false, false], Duration::from_millis(200)),
        0
    );
    assert_eq!(app.escape_presses_seen(), 1);
}

#[test]
fn escape_reaches_a_focused_cap_window_untouched() {
    let _x = X.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(app) = OtherApp::open() else {
        return;
    };
    app.claim_for_this_process();
    let mut grabs = Grabs::connect().unwrap();

    sync_for(&mut grabs, [true, false], Duration::from_millis(50));
    assert!(
        app.escape_is_free(),
        "Escape grabbed while Cap has the focus"
    );
    app.press_escape();
    assert_eq!(
        sync_for(&mut grabs, [true, false], Duration::from_millis(200)),
        0
    );
    assert_eq!(app.escape_presses_seen(), 1);
}

#[test]
fn a_key_taken_just_as_cap_gets_the_focus_goes_to_cap() {
    let _x = X.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(other) = OtherApp::open() else {
        return;
    };
    let mut grabs = Grabs::connect().unwrap();
    sync_for(&mut grabs, [true, false], Duration::from_millis(50));
    assert!(!other.escape_is_free(), "Escape was never grabbed");

    // The focus moves to a Cap window and Escape is pressed before the next
    // check lets go of the grab.
    let Some(cap) = OtherApp::open() else {
        return;
    };
    cap.claim_for_this_process();
    cap.press_escape();
    assert_eq!(
        sync_for(&mut grabs, [true, false], Duration::from_millis(200)),
        0,
        "the global handler took a key meant for Cap's window"
    );
    assert_eq!(cap.escape_presses_seen(), 1);
    assert_eq!(other.escape_presses_seen(), 0);
    assert!(cap.escape_is_free(), "Escape still held with Cap focused");
}

#[test]
fn a_closed_connection_gives_escape_back() {
    let _x = X.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(app) = OtherApp::open() else {
        return;
    };
    let mut grabs = Grabs::connect().unwrap();
    sync_for(&mut grabs, [true, false], Duration::from_millis(50));
    assert!(!app.escape_is_free(), "Escape was never grabbed");

    // What a crash or a kill does: the connection closes with the grab held.
    drop(grabs);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app.escape_is_free() {
        assert!(
            Instant::now() < deadline,
            "Escape still held after the connection closed"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    app.press_escape();
    assert_eq!(app.escape_presses_seen(), 1);
}

/// The platform calls the pickers make: on base these were no-ops, so the
/// picker never heard an Escape pressed in another app.
#[test]
fn the_picker_hears_escape_pressed_in_another_app() {
    let _x = X.lock().unwrap_or_else(|poison| poison.into_inner());
    // Registration is a no-op in a Wayland session, by design.
    if cap_recording::screenshot::uses_wayland_portal() {
        eprintln!("Wayland session: skipped");
        return;
    }
    let Some(app) = OtherApp::open() else {
        return;
    };
    let presses = crate::platform::escape_hotkey_events();
    crate::platform::register_escape_hotkey();
    let held = Instant::now() + Duration::from_secs(2);
    // Probing with grab_key can win the race against the worker and prevent
    // registration. Wait for a real press to be intercepted instead.
    loop {
        app.press_escape();
        if app.escape_presses_seen() == 0 {
            break;
        }
        assert!(
            Instant::now() < held,
            "register_escape_hotkey grabbed nothing"
        );
    }
    assert!(
        presses.recv_timeout(Duration::from_secs(1)).is_ok(),
        "the picker did not hear Escape"
    );

    crate::platform::unregister_escape_hotkey();
    let released = Instant::now() + Duration::from_secs(2);
    while !app.escape_is_free() {
        assert!(
            Instant::now() < released,
            "Escape still held after unregister"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    app.press_escape();
    assert_eq!(app.escape_presses_seen(), 1);
    assert!(presses.try_recv().is_err());

    // Nothing wanted: the grab thread ends rather than polling on.
    let ended = Instant::now() + Duration::from_secs(1);
    while super::WORKER.lock().unwrap().is_some() {
        assert!(Instant::now() < ended, "the grab thread is still running");
        std::thread::sleep(Duration::from_millis(10));
    }
}
