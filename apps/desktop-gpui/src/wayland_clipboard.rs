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

/// The activation tokens the desktop sent with the latest press and release
/// of the recording Stop shortcut, and when each came. GNOME has no data
/// control, so the share link copied after that Stop needs a focused window of
/// Cap's: the press's token raises Cap for the copy, and the release's brings
/// the browser the link opens in to the front after it.
static STOP_ACTIVATION: std::sync::Mutex<Option<(String, std::time::Instant)>> =
    std::sync::Mutex::new(None);
static STOP_RELEASE_ACTIVATION: std::sync::Mutex<Option<(String, std::time::Instant)>> =
    std::sync::Mutex::new(None);

/// How long a Stop press's activation token is offered to the copy after it.
const STOP_ACTIVATION_FRESH: std::time::Duration = std::time::Duration::from_secs(15);

/// The longest a link copy waits for one of Cap's windows to be focused.
const LINK_FOCUS_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// When the main window is raised with the token, in ms after the copy. It
/// maps a moment after it is shown, and a raise sent before then is lost.
const LINK_RAISE_AT_MS: [u64; 4] = [0, 150, 400, 1000];

/// The programs that open a link with an activation token, in order: the ones
/// gpui's own open tries first.
const LINK_OPENERS: &[&[&str]] = &[&["xdg-open"], &["gio", "open"]];

/// The newest link copy; an older one still waiting for focus gives way.
static LATEST_LINK_COPY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Keeps the activation token of a recording Stop shortcut press.
pub fn remember_stop_activation(token: Option<&str>) {
    remember_in(&mut stop_activation(), token, std::time::Instant::now());
}

/// Keeps the activation token of a recording Stop shortcut release.
pub fn remember_stop_release_activation(token: Option<&str>) {
    remember_in(
        &mut stop_release_activation(),
        token,
        std::time::Instant::now(),
    );
}

/// Drops the kept Stop tokens: the recording they came with has ended, and a
/// later copy must not raise Cap or a browser with them.
pub fn forget_stop_activation() {
    stop_activation().take();
    stop_release_activation().take();
}

fn stop_activation() -> std::sync::MutexGuard<'static, Option<(String, std::time::Instant)>> {
    STOP_ACTIVATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn stop_release_activation() -> std::sync::MutexGuard<'static, Option<(String, std::time::Instant)>>
{
    STOP_RELEASE_ACTIVATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn remember_in(
    slot: &mut Option<(String, std::time::Instant)>,
    token: Option<&str>,
    now: std::time::Instant,
) {
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        *slot = Some((token.to_owned(), now));
    }
}

/// Starts a link copy; an older copy still waiting for focus gives way.
fn begin_link_copy() -> u64 {
    LATEST_LINK_COPY.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

fn is_latest_link_copy(copy: u64) -> bool {
    LATEST_LINK_COPY.load(std::sync::atomic::Ordering::SeqCst) == copy
}

fn take_fresh_activation(
    slot: &mut Option<(String, std::time::Instant)>,
    now: std::time::Instant,
) -> Option<String> {
    let (token, at) = slot.take()?;
    (now.saturating_duration_since(at) <= STOP_ACTIVATION_FRESH).then_some(token)
}

/// How a link is copied on this desktop at this moment.
#[derive(Debug, PartialEq, Eq)]
enum LinkCopy {
    /// Not Wayland: gpui's own write, as before.
    Gpui,
    /// One of Cap's windows has the keyboard, so the usual write works.
    Focused,
    /// Data control where the desktop has it, else once Cap is focused.
    Unfocused,
}

fn link_copy(wayland: bool, focused: bool) -> LinkCopy {
    match (wayland, focused) {
        (false, _) => LinkCopy::Gpui,
        (true, true) => LinkCopy::Focused,
        (true, false) => LinkCopy::Unfocused,
    }
}

/// When a link that opens in the browser after the recording opens,
/// against the copy.
#[derive(Debug, PartialEq, Eq)]
enum OpenLink {
    BeforeCopy,
    AfterCopy,
}

/// X11 keeps the order it always had. A copy that raises Cap opens the link
/// after it, so the browser is not left behind Cap; with no token nothing
/// raises Cap, so the link opens at once as it always did.
fn open_link_at(copy: &LinkCopy, raises_cap: bool) -> OpenLink {
    match copy {
        LinkCopy::Gpui => OpenLink::BeforeCopy,
        LinkCopy::Focused => OpenLink::AfterCopy,
        LinkCopy::Unfocused if raises_cap => OpenLink::AfterCopy,
        LinkCopy::Unfocused => OpenLink::BeforeCopy,
    }
}

/// Copies a share link made after a recording, and opens `open` in the
/// browser when the recording asks for that. On Wayland no window of Cap's
/// has focus then: data control takes the link on Plasma and the wlroots
/// desktops; on GNOME the main window, shown again after the recording, is
/// raised with the Stop press's activation token, the link is written once
/// it has focus, and then the browser opens with the release's token.
pub fn copy_link(link: String, open: Option<String>, cx: &mut gpui::App) {
    let copy = begin_link_copy();
    let item = ClipboardItem::new_string(link);
    let how = link_copy(
        cap_recording::screenshot::uses_wayland_portal(),
        cx.active_window().is_some(),
    );
    match how {
        LinkCopy::Gpui => {
            if let Some(url) = &open {
                cx.open_url(url);
            }
            cx.write_to_clipboard(item);
        }
        LinkCopy::Focused => {
            if let Err(error) = write(item, cx) {
                tracing::warn!("copying the share link failed: {error:#}");
            }
            if let Some(url) = &open {
                cx.open_url(url);
            }
        }
        LinkCopy::Unfocused => copy_link_unfocused(item, open, copy, cx),
    }
}

fn copy_link_unfocused(
    item: ClipboardItem,
    mut open: Option<String>,
    copy: u64,
    cx: &mut gpui::App,
) {
    use std::time::{Duration, Instant};

    match set(data_control_entries(&item)) {
        Ok(()) => {
            tracing::info!("share link copied through the desktop's data control");
            if let Some(url) = &open {
                cx.open_url(url);
            }
            return;
        }
        Err(error) => {
            tracing::info!("{error:#}; the share link waits for a window of Cap's to be focused");
        }
    }
    let token = take_fresh_activation(&mut stop_activation(), Instant::now());
    let release = take_fresh_activation(&mut stop_release_activation(), Instant::now());
    if open_link_at(&LinkCopy::Unfocused, token.is_some()) == OpenLink::BeforeCopy
        && let Some(url) = open.take()
    {
        cx.open_url(&url);
    }
    let main: gpui::AnyWindowHandle = cx.global::<crate::app_windows::AppWindows>().main.into();
    cx.spawn(async move |cx| {
        let started = Instant::now();
        let mut raises = LINK_RAISE_AT_MS.iter().peekable();
        loop {
            if !is_latest_link_copy(copy) {
                break;
            }
            if cx.update(|cx| cx.active_window().is_some()) {
                match cx.update(|cx| write(item.clone(), cx)) {
                    Ok(()) => tracing::info!(
                        waited_ms = started.elapsed().as_millis() as u64,
                        "share link copied once a window of Cap's was focused"
                    ),
                    Err(error) => tracing::warn!("copying the share link failed: {error:#}"),
                }
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= LINK_FOCUS_LIMIT {
                tracing::warn!(
                    had_activation_token = token.is_some(),
                    "share link not copied: no window of Cap's was focused in time"
                );
                break;
            }
            if let Some(token) = &token
                && raises
                    .next_if(|at| elapsed >= Duration::from_millis(**at))
                    .is_some()
            {
                let token = token.clone();
                if main
                    .update(cx, |_, window, _| window.activate_window_with_token(token))
                    .is_err()
                {
                    tracing::warn!("the main window was gone before it could be raised");
                }
            }
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
        if let Some(url) = open {
            cx.update(|cx| open_link(url, release, cx));
        }
    })
    .detach();
}

/// Opens `url` in the browser. With the desktop's activation token the
/// browser comes to the front, as when a person opens a link; without one,
/// gpui's own open, as before.
fn open_link(url: String, token: Option<String>, cx: &gpui::App) {
    let Some(token) = token else {
        cx.open_url(&url);
        return;
    };
    let fallback = url.clone();
    let spawned = std::thread::Builder::new()
        .name("share-link-open".into())
        .spawn(move || match run_openers(LINK_OPENERS, &url, &token) {
            Ok(opener) => tracing::info!(%opener, "share link opened with the Stop release's activation token"),
            Err(errors) => tracing::warn!(%errors, "share link not opened: no opener worked"),
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the share link opener; opening it without a token");
        cx.open_url(&fallback);
    }
}

/// Runs each opener in turn with `url` and the activation token until one
/// succeeds: the one that did, or every failure.
fn run_openers(openers: &[&[&str]], url: &str, token: &str) -> Result<String, String> {
    use std::process::{Command, Stdio};
    let mut errors = Vec::new();
    for opener in openers {
        let Some((program, args)) = opener.split_first() else {
            continue;
        };
        let status = Command::new(program)
            .args(args)
            .arg(url)
            .env("XDG_ACTIVATION_TOKEN", token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match status {
            Ok(status) if status.success() => return Ok(opener.join(" ")),
            Ok(status) => errors.push(format!("{}: {status}", opener.join(" "))),
            Err(error) => errors.push(format!("{}: {error}", opener.join(" "))),
        }
    }
    Err(errors.join("; "))
}

#[cfg(test)]
mod link_copy_tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_link_waits_for_focus_only_on_wayland_with_no_window_of_caps_focused() {
        assert_eq!(link_copy(false, false), LinkCopy::Gpui);
        assert_eq!(link_copy(false, true), LinkCopy::Gpui);
        assert_eq!(link_copy(true, true), LinkCopy::Focused);
        assert_eq!(link_copy(true, false), LinkCopy::Unfocused);
    }

    #[test]
    fn the_browser_opens_after_a_copy_that_raises_cap_and_at_once_otherwise() {
        // X11 keeps its order: open, then copy.
        assert_eq!(open_link_at(&LinkCopy::Gpui, false), OpenLink::BeforeCopy);
        assert_eq!(open_link_at(&LinkCopy::Gpui, true), OpenLink::BeforeCopy);
        assert_eq!(open_link_at(&LinkCopy::Focused, false), OpenLink::AfterCopy);
        // GNOME after a shortcut Stop: Cap is raised, so the browser follows.
        assert_eq!(
            open_link_at(&LinkCopy::Unfocused, true),
            OpenLink::AfterCopy
        );
        // No token (a tray Stop): nothing raises Cap, so no wait.
        assert_eq!(
            open_link_at(&LinkCopy::Unfocused, false),
            OpenLink::BeforeCopy
        );
    }

    #[test]
    fn the_next_opener_runs_when_one_is_missing_and_every_failure_is_reported() {
        let missing: &[&str] = &["/nonexistent/k12-opener"];
        let works: &[&str] = &["true"];
        let fails: &[&str] = &["false"];
        assert_eq!(
            run_openers(&[missing, works], "https://cap.link/x", "token").as_deref(),
            Ok("true")
        );
        let errors = run_openers(&[missing, fails], "https://cap.link/x", "token").unwrap_err();
        assert!(errors.contains("/nonexistent/k12-opener"), "{errors}");
        assert!(errors.contains("false"), "{errors}");
        assert!(run_openers(&[], "https://cap.link/x", "token").is_err());
    }

    #[test]
    fn a_stop_press_token_is_used_once_and_only_while_fresh() {
        let at = Instant::now();
        let mut slot = Some(("token".to_string(), at));
        assert_eq!(
            take_fresh_activation(&mut slot, at + Duration::from_secs(2)).as_deref(),
            Some("token")
        );
        assert_eq!(take_fresh_activation(&mut slot, at), None);

        let mut stale = Some(("token".to_string(), at));
        assert_eq!(
            take_fresh_activation(
                &mut stale,
                at + STOP_ACTIVATION_FRESH + Duration::from_millis(1)
            ),
            None
        );
        assert!(stale.is_none());
    }

    #[test]
    fn an_empty_or_missing_token_is_not_kept() {
        let at = Instant::now();
        let mut slot = None;
        remember_in(&mut slot, Some("kept"), at);
        remember_in(&mut slot, None, at);
        remember_in(&mut slot, Some(""), at);
        assert_eq!(
            take_fresh_activation(&mut slot, at).as_deref(),
            Some("kept")
        );
    }

    #[test]
    fn a_token_is_forgotten_when_its_recording_ends() {
        remember_stop_activation(Some("from the stop press"));
        remember_stop_release_activation(Some("from the stop release"));
        forget_stop_activation();
        assert_eq!(
            take_fresh_activation(&mut stop_activation(), Instant::now()),
            None
        );
        assert_eq!(
            take_fresh_activation(&mut stop_release_activation(), Instant::now()),
            None
        );
    }

    #[test]
    fn a_newer_copy_takes_over_from_one_still_waiting() {
        let waiting = begin_link_copy();
        assert!(is_latest_link_copy(waiting));
        let newer = begin_link_copy();
        assert!(!is_latest_link_copy(waiting));
        assert!(is_latest_link_copy(newer));
    }
}
