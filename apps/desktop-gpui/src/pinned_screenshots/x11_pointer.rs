//! X11: the pointer moving anywhere on the screen, for pins that get no mouse
//! events of their own. XInput 2 reports raw motion to a client that asks for
//! it on the root window, so nothing runs while the pointer is still.

use std::sync::Arc;

use x11rb::{
    connection::Connection as _,
    errors::ConnectionError,
    protocol::{
        Event,
        xinput::{self, ConnectionExt as _, XIEventMask},
        xproto::{
            ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
};

/// `XIAllMasterDevices`: one event a move, not one more for each device the
/// pointer is made of.
const ALL_MASTER_DEVICES: xinput::DeviceId = 1;

pub struct PointerWatch {
    connection: Arc<RustConnection>,
    /// Never shown: a message to it ends the thread's wait.
    stop: Window,
}

/// Sends to `moved` as the pointer moves, until the watch is dropped. `None`
/// without an X server that reports raw motion.
pub fn watch(moved: flume::Sender<()>) -> Option<PointerWatch> {
    let watch = PointerWatch::connect()
        .inspect_err(|error| tracing::info!(%error, "pointer moves are not reported here"))
        .ok()?;
    let connection = watch.connection.clone();
    std::thread::Builder::new()
        .name("cap-x11-pointer".into())
        .spawn(move || {
            if let Err(error) = report_moves(&connection, &moved) {
                tracing::warn!(%error, "pointer moves are no longer reported");
            }
        })
        .inspect_err(|error| tracing::warn!(%error, "the pointer thread did not start"))
        .ok()?;
    Some(watch)
}

impl PointerWatch {
    fn connect() -> anyhow::Result<Self> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        // Raw events reach a client while another one holds a grab only from
        // version 2.1 on.
        let version = connection.xinput_xi_query_version(2, 2)?.reply()?;
        anyhow::ensure!(
            (version.major_version, version.minor_version) >= (2, 1),
            "XInput {}.{}",
            version.major_version,
            version.minor_version
        );
        let stop = connection.generate_id()?;
        connection
            .create_window(
                0,
                stop,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )?
            .check()?;
        connection
            .xinput_xi_select_events(
                root,
                &[xinput::EventMask {
                    deviceid: ALL_MASTER_DEVICES,
                    mask: vec![XIEventMask::RAW_MOTION],
                }],
            )?
            .check()?;
        Ok(Self {
            connection: Arc::new(connection),
            stop,
        })
    }
}

impl Drop for PointerWatch {
    fn drop(&mut self) {
        let message = ClientMessageEvent::new(32, self.stop, x11rb::NONE, [0u32; 5]);
        let sent = self
            .connection
            .send_event(false, self.stop, EventMask::NO_EVENT, message)
            .and_then(|_| self.connection.flush());
        if let Err(error) = sent {
            tracing::debug!(%error, "the pointer thread was not told to stop");
        }
    }
}

fn report_moves(
    connection: &RustConnection,
    moved: &flume::Sender<()>,
) -> Result<(), ConnectionError> {
    loop {
        let mut next = Some(connection.wait_for_event()?);
        let mut any = false;
        while let Some(event) = next {
            match event {
                Event::ClientMessage(_) => return Ok(()),
                Event::XinputRawMotion(_) => any = true,
                _ => {}
            }
            next = connection.poll_for_event()?;
        }
        if any {
            let _ = moved.try_send(());
            // A mouse can report a thousand moves a second.
            std::thread::sleep(super::POINTER_INTERVAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use x11rb::protocol::{xproto::MOTION_NOTIFY_EVENT, xtest::ConnectionExt as _};

    use super::*;

    /// Moves the pointer, so it needs an X server nobody is using: CI runs the
    /// Linux tests under `xvfb-run`, and `CI=1 xvfb-run` does the same locally.
    #[test]
    fn moves_are_reported_until_the_watch_is_dropped() {
        if std::env::var_os("CI").is_none() {
            eprintln!("moves the pointer, and CI is not set: skipped");
            return;
        }
        let (moved, moves) = flume::bounded(1);
        let watch = watch(moved).expect("an X server with XInput 2 (xvfb-run)");
        assert!(moves.recv_timeout(Duration::from_millis(100)).is_err());

        let (connection, _) = x11rb::connect(None).unwrap();
        for offset in [3, -3] {
            connection
                .xtest_fake_input(MOTION_NOTIFY_EVENT, 1, 0, x11rb::NONE, offset, offset, 0)
                .unwrap()
                .check()
                .unwrap();
            moves.recv_timeout(Duration::from_secs(5)).unwrap();
        }

        drop(watch);
        let ended = loop {
            if let Err(error) = moves.recv_timeout(Duration::from_secs(5)) {
                break error;
            }
        };
        assert_eq!(ended, flume::RecvTimeoutError::Disconnected);
    }
}
