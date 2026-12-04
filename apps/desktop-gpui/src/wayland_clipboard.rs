//! Wayland: a clipboard write with no window of Cap's focused, such as the
//! copy of a window picked in the desktop's own picker. The usual protocol
//! takes a selection only from the focused app; the data control protocol,
//! which Plasma and the wlroots desktops offer for clipboard managers, takes
//! it from any client, with no window to open: the standard
//! `ext_data_control_v1`, or the wlroots protocol it grew from. GNOME has no
//! data control.

use std::path::Path;

use anyhow::Context as _;
use gpui::{ClipboardEntry, ClipboardItem};
use wayland_client::Connection;

/// `cx.try_write_to_clipboard`, and on Wayland, where that needs a focused
/// window of Cap's, the same item through data control when it is refused.
pub fn write(item: ClipboardItem, cx: &gpui::App) -> anyhow::Result<()> {
    let entries = data_control_entries(&item);
    match cx.try_write_to_clipboard(item) {
        Ok(()) => Ok(()),
        Err(error) if cap_recording::screenshot::uses_wayland_portal() => match set(entries) {
            Ok(()) => {
                tracing::info!("clipboard written through the desktop's data control");
                Ok(())
            }
            Err(data_control) => Err(error.context(format!("{data_control:#}"))),
        },
        Err(error) => Err(error),
    }
}

/// The item as (MIME type, bytes) pairs, the way gpui offers it.
fn data_control_entries(item: &ClipboardItem) -> Vec<(String, Vec<u8>)> {
    let mut entries = Vec::new();
    let mut uris = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                entries.push((image.format.mime_type().to_string(), image.bytes.clone()));
            }
            ClipboardEntry::ExternalPaths(paths) => {
                uris.extend(paths.paths().iter().map(|path| file_uri(path)));
            }
            ClipboardEntry::String(text) => {
                for mime in [
                    "text/plain;charset=utf-8",
                    "text/plain",
                    "UTF8_STRING",
                    "STRING",
                    "TEXT",
                ] {
                    entries.push((mime.to_string(), text.text().as_bytes().to_vec()));
                }
            }
        }
    }
    if !uris.is_empty() {
        entries.push(("text/uri-list".into(), uris.join("\r\n").into_bytes()));
        entries.push((
            "x-special/gnome-copied-files".into(),
            format!("copy\n{}", uris.join("\n")).into_bytes(),
        ));
    }
    entries
}

/// A `file://` URI with everything but unreserved characters and `/`
/// percent-encoded.
fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt as _;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// Puts `entries` on the clipboard through whichever data control the
/// desktop offers, and serves them from a thread of their own until another
/// selection replaces them.
fn set(entries: Vec<(String, Vec<u8>)>) -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("connecting to the Wayland display")?;
    if ext::set(&connection, entries.clone())? || wlr::set(&connection, entries)? {
        return Ok(());
    }
    anyhow::bail!("the desktop has no data control")
}

/// One data control protocol. The standard one and the wlroots one share
/// their requests and events, so one body binds and serves either.
macro_rules! data_control {
    ($name:ident, $versions:expr, $manager:ty, [$($device_module:ident)::+], $device:ty, $offer:ty, [$($source_module:ident)::+], $source:ty) => {
        mod $name {
            use std::io::Write as _;

            use anyhow::Context as _;
            use wayland_client::globals::{GlobalListContents, registry_queue_init};
            use wayland_client::protocol::{wl_registry, wl_seat};
            use wayland_client::{Connection, Dispatch, QueueHandle};

            use $($device_module)::+ as device;
            use $($source_module)::+ as source;

            pub(super) struct State {
                entries: Vec<(String, Vec<u8>)>,
                cancelled: bool,
            }

            /// False where the desktop does not offer this protocol.
            pub(super) fn set(
                connection: &Connection,
                entries: Vec<(String, Vec<u8>)>,
            ) -> anyhow::Result<bool> {
                let (globals, mut queue) = registry_queue_init::<State>(connection)
                    .context("reading the Wayland globals")?;
                let qh = queue.handle();
                let Ok(manager) = globals.bind::<$manager, _, _>(&qh, $versions, ()) else {
                    return Ok(false);
                };
                let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).context("no seat")?;
                let device = manager.get_data_device(&seat, &qh, ());
                let source = manager.create_data_source(&qh, ());
                for (mime, _) in &entries {
                    source.offer(mime.clone());
                }
                device.set_selection(Some(&source));
                let mut state = State {
                    entries,
                    cancelled: false,
                };
                queue
                    .roundtrip(&mut state)
                    .context("the desktop did not take the selection")?;
                std::thread::Builder::new()
                    .name("wayland-clipboard".into())
                    .spawn(move || {
                        let _alive = (manager, seat, device, source);
                        while !state.cancelled {
                            if queue.blocking_dispatch(&mut state).is_err() {
                                break;
                            }
                        }
                    })
                    .context("starting the clipboard thread")?;
                Ok(true)
            }

            impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
                fn event(
                    _: &mut Self,
                    _: &wl_registry::WlRegistry,
                    _: wl_registry::Event,
                    _: &GlobalListContents,
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }

            impl Dispatch<wl_seat::WlSeat, ()> for State {
                fn event(
                    _: &mut Self,
                    _: &wl_seat::WlSeat,
                    _: wl_seat::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }

            impl Dispatch<$manager, ()> for State {
                fn event(
                    _: &mut Self,
                    _: &$manager,
                    _: <$manager as wayland_client::Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }

            impl Dispatch<$device, ()> for State {
                fn event(
                    _: &mut Self,
                    _: &$device,
                    _: device::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }

                wayland_client::event_created_child!(State, $device, [
                    device::EVT_DATA_OFFER_OPCODE => ($offer, ()),
                ]);
            }

            impl Dispatch<$offer, ()> for State {
                fn event(
                    _: &mut Self,
                    _: &$offer,
                    _: <$offer as wayland_client::Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }

            impl Dispatch<$source, ()> for State {
                fn event(
                    state: &mut Self,
                    data_source: &$source,
                    event: source::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    match event {
                        source::Event::Send { mime_type, fd } => {
                            if let Some((_, bytes)) =
                                state.entries.iter().find(|(mime, _)| *mime == mime_type)
                            {
                                // A reader that closes early is not an error here.
                                let _ = std::fs::File::from(fd).write_all(bytes);
                            }
                        }
                        source::Event::Cancelled => {
                            data_source.destroy();
                            state.cancelled = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    };
}

data_control!(
    ext,
    1..=1,
    wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1,
    [wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1],
    wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::ExtDataControlDeviceV1,
    wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1,
    [wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1],
    wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::ExtDataControlSourceV1
);

data_control!(
    wlr,
    1..=2,
    wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    [wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1],
    wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    [wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_source_v1],
    wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_source_v1::ZwlrDataControlSourceV1
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_percent_encode_everything_but_the_path() {
        assert_eq!(
            file_uri(Path::new("/tmp/clip board/#café.png")),
            "file:///tmp/clip%20board/%23caf%C3%A9.png"
        );
    }

    #[test]
    fn an_image_and_its_file_are_offered_as_gpui_offers_them() {
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                    vec![std::path::PathBuf::from("/tmp/a.png")].into(),
                )),
                ClipboardEntry::Image(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    vec![1, 2, 3],
                )),
            ],
        };
        let entries = data_control_entries(&item);
        let mimes: Vec<_> = entries.iter().map(|(mime, _)| mime.as_str()).collect();
        assert_eq!(
            mimes,
            ["image/png", "text/uri-list", "x-special/gnome-copied-files"]
        );
        assert_eq!(entries[0].1, [1, 2, 3]);
        assert_eq!(entries[1].1, b"file:///tmp/a.png");
        assert_eq!(entries[2].1, b"copy\nfile:///tmp/a.png");
    }
}
