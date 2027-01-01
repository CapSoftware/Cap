//! Native window treatment gpui does not expose.
//!
//! The Tauri app gives its windows their panel behavior in
//! `apps/desktop/src-tauri/src/windows.rs`: converted to NSPanel via
//! `tauri_nspanel`, raised to a specific window level, joined to all Spaces.
//! gpui exposes none of that, but its `Window` implements
//! `raw_window_handle::HasWindowHandle`, and on macOS the AppKit handle's
//! `ns_view` reaches the `NSWindow`, where the same AppKit calls apply.
//!
//! Everything here must run on the main thread. gpui's foreground executor is
//! the main thread, and every caller sits inside a `Window` update, so that
//! holds by construction.

/// `MAIN_PANEL_LEVEL` in `windows.rs`: above normal windows and the Dock's
/// auto-hide reveal, below context menus.
pub const MAIN_WINDOW_LEVEL: isize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(any(target_os = "linux", test))]
pub(crate) enum LinuxFileDialogError {
    Busy,
    BeforeDispatch(String),
    NativeResponse(String),
    Indeterminate(String),
    RestartRequired,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxFileDialogError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Busy => crate::i18n::tr::dialog::file::busy().into(),
            Self::BeforeDispatch(error) | Self::NativeResponse(error) => {
                crate::i18n::tr::dialog::file::failed(error)
            }
            Self::Indeterminate(_) | Self::RestartRequired => {
                crate::i18n::tr::dialog::file::unconfirmed().into()
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
type LinuxFileDialogResult = Result<Option<std::path::PathBuf>, LinuxFileDialogError>;

#[cfg(any(target_os = "linux", test))]
struct FileDialogPermit<'a> {
    active: &'a std::sync::atomic::AtomicU8,
    completed: bool,
}

#[cfg(any(target_os = "linux", test))]
impl<'a> FileDialogPermit<'a> {
    fn acquire(active: &'a std::sync::atomic::AtomicU8) -> Result<Self, LinuxFileDialogError> {
        match active.compare_exchange(
            0,
            1,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        ) {
            Ok(_) => Ok(Self {
                active,
                completed: false,
            }),
            Err(2) => Err(LinuxFileDialogError::RestartRequired),
            Err(_) => Err(LinuxFileDialogError::Busy),
        }
    }

    fn allow_reuse(&mut self) {
        self.completed = true;
    }
}

#[cfg(any(target_os = "linux", test))]
impl Drop for FileDialogPermit<'_> {
    fn drop(&mut self) {
        if self.completed {
            let _ = self.active.compare_exchange(
                1,
                0,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            );
        } else {
            self.active.store(2, std::sync::atomic::Ordering::Release);
        }
    }
}

#[cfg(any(target_os = "linux", test))]
async fn complete_file_dialog(
    mut permit: FileDialogPermit<'_>,
    dialog: impl std::future::Future<Output = LinuxFileDialogResult>,
    sender: flume::Sender<LinuxFileDialogResult>,
) {
    let result = dialog.await;
    if !matches!(result, Err(LinuxFileDialogError::Indeterminate(_))) {
        permit.allow_reuse();
    }
    drop(permit);
    let _ = sender.send(result);
}

#[cfg(target_os = "linux")]
pub(crate) enum LinuxFileDialogParent {
    Wayland(wayland_client::protocol::wl_surface::WlSurface),
    X11(std::os::raw::c_ulong),
}

#[cfg(target_os = "linux")]
impl LinuxFileDialogParent {
    pub(crate) fn from_window(window: &gpui::Window) -> Option<Self> {
        if let Some(surface) = window.wayland_surface() {
            return Some(Self::Wayland(surface));
        }
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => Some(Self::X11(handle.window)),
            RawWindowHandle::Xcb(handle) => Some(Self::X11(handle.window.get().into())),
            _ => None,
        }
    }

    pub(crate) async fn identifier(self) -> Option<ashpd::WindowIdentifier> {
        match self {
            Self::Wayland(surface) => {
                use wayland_client::Proxy;
                if !surface.is_alive() {
                    return None;
                }
                ashpd::WindowIdentifier::from_wayland(&surface).await
            }
            Self::X11(id) => Some(ashpd::WindowIdentifier::from_xid(id)),
        }
    }
}

#[cfg(target_os = "linux")]
async fn run_linux_file_dialog<F, Fut>(
    cx: &mut gpui::AsyncApp,
    owner: Option<(gpui::AnyWindowHandle, gpui::EntityId)>,
    parent: Option<LinuxFileDialogParent>,
    dialog: F,
) -> LinuxFileDialogResult
where
    F: FnOnce(Option<ashpd::WindowIdentifier>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = LinuxFileDialogResult> + Send + 'static,
{
    static ACTIVE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let permit = FileDialogPermit::acquire(&ACTIVE)?;
    let (ready_sender, ready_receiver) = flume::bounded(1);
    let (approval_sender, approval_receiver) = flume::bounded(1);
    let (sender, receiver) = flume::bounded(1);
    // ashpd does not close dispatched requests on drop; retain the worker and
    // admission through a native response, or disable reuse when closure is unknown.
    gpui_tokio::Tokio::spawn(
        cx,
        complete_file_dialog(
            permit,
            async move {
                use futures_util::{FutureExt, StreamExt};
                let connection = ashpd::zbus::Connection::session()
                    .await
                    .map_err(|error| LinuxFileDialogError::BeforeDispatch(error.to_string()))?;
                let proxy = ashpd::zbus::fdo::DBusProxy::new(&connection)
                    .await
                    .map_err(|error| LinuxFileDialogError::BeforeDispatch(error.to_string()))?;
                let mut owner_changes = proxy
                    .receive_name_owner_changed_with_args(&[(0, "org.freedesktop.portal.Desktop")])
                    .await
                    .map_err(|error| LinuxFileDialogError::BeforeDispatch(error.to_string()))?;
                let identifier = match parent {
                    Some(parent) => parent.identifier().await,
                    None => None,
                };
                if ready_sender.send(()).is_err()
                    || approval_receiver.recv_async().await != Ok(true)
                {
                    return Ok(None);
                }
                while let Some(change) = owner_changes.next().now_or_never() {
                    let Some(change) = change else {
                        return Err(LinuxFileDialogError::BeforeDispatch(
                            "The desktop portal connection closed.".into(),
                        ));
                    };
                    match change.args() {
                        Ok(args) if args.old_owner().is_some() => {
                            return Err(LinuxFileDialogError::BeforeDispatch(
                                "The desktop portal restarted before the dialog could open.".into(),
                            ));
                        }
                        Ok(_) => {}
                        Err(error) => {
                            return Err(LinuxFileDialogError::BeforeDispatch(error.to_string()));
                        }
                    }
                }
                let owner_lost = async {
                    loop {
                        let Some(change) = owner_changes.next().await else {
                            return "The desktop portal connection closed.".to_owned();
                        };
                        match change.args() {
                            Ok(args) if args.old_owner().is_some() => {
                                return "The desktop portal restarted while the dialog was open."
                                    .to_owned();
                            }
                            Ok(_) => {}
                            Err(error) => return error.to_string(),
                        }
                    }
                };
                tokio::select! {
                    biased;
                    result = dialog(identifier) => result,
                    error = owner_lost => Err(LinuxFileDialogError::Indeterminate(error)),
                }
            },
            sender,
        ),
    )
    .detach();
    if ready_receiver.recv_async().await.is_ok() {
        let owner_exists = owner.is_none_or(|(owner, expected_root)| {
            cx.update(|cx| {
                owner
                    .update(cx, |root, _, _| root.entity_id() == expected_root)
                    .unwrap_or(false)
            })
        });
        let _ = approval_sender.send(owner_exists);
    }
    match receiver.recv_async().await {
        Ok(result) => result,
        Err(error) => {
            ACTIVE.store(2, std::sync::atomic::Ordering::Release);
            Err(LinuxFileDialogError::Indeterminate(error.to_string()))
        }
    }
}

#[cfg(target_os = "linux")]
fn portal_file_response(
    request: ashpd::desktop::Request<ashpd::desktop::file_chooser::SelectedFiles>,
) -> LinuxFileDialogResult {
    portal_file_response_and_choice(request, "").0
}

/// The chosen file, and the value picked for the choice `choice` when the
/// desktop's dialog showed it. A request's response can be read only once.
#[cfg(target_os = "linux")]
fn portal_file_response_and_choice(
    request: ashpd::desktop::Request<ashpd::desktop::file_chooser::SelectedFiles>,
    choice: &str,
) -> (LinuxFileDialogResult, Option<String>) {
    match request.response() {
        Ok(response) => {
            let picked = response
                .choices()
                .iter()
                .find(|(id, _)| id == choice)
                .map(|(_, value)| value.clone());
            let path = response
                .uris()
                .first()
                .map(|uri| {
                    uri.to_file_path().map_err(|()| {
                        LinuxFileDialogError::NativeResponse(
                            "The selected location is not a local file.".into(),
                        )
                    })
                })
                .transpose();
            (path, picked)
        }
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => (Ok(None), None),
        Err(error) => (
            Err(LinuxFileDialogError::NativeResponse(error.to_string())),
            None,
        ),
    }
}

#[cfg(target_os = "linux")]
fn portal_filters(filters: &[(&str, &[&str])]) -> Vec<ashpd::desktop::file_chooser::FileFilter> {
    filters
        .iter()
        .map(|(name, extensions)| {
            extensions.iter().fold(
                ashpd::desktop::file_chooser::FileFilter::new(*name),
                |filter, extension| {
                    if extension.is_empty() || *extension == "*" {
                        filter.glob("*")
                    } else {
                        filter.glob(&format!("*.{extension}"))
                    }
                },
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
async fn linux_open_file_panel(
    filters: &[(&str, &[&str])],
    directory: Option<std::path::PathBuf>,
    select_folder: bool,
    owner: Option<(gpui::AnyWindowHandle, gpui::EntityId)>,
    parent: Option<LinuxFileDialogParent>,
    cx: &mut gpui::AsyncApp,
) -> LinuxFileDialogResult {
    let filters = portal_filters(filters);
    run_linux_file_dialog(cx, owner, parent, move |identifier| async move {
        let request = ashpd::desktop::file_chooser::OpenFileRequest::default()
            .identifier(identifier)
            .multiple(false)
            .directory(select_folder.then_some(true))
            .filters(filters)
            .current_folder::<&std::path::PathBuf>(directory.as_ref())
            .map_err(|error| LinuxFileDialogError::BeforeDispatch(error.to_string()))?
            .send()
            .await
            .map_err(|error| LinuxFileDialogError::Indeterminate(error.to_string()))?;
        portal_file_response(request)
    })
    .await
}

#[cfg(target_os = "linux")]
async fn linux_save_file_panel(
    suggested: &str,
    extensions: &[&str],
    owner: Option<(gpui::AnyWindowHandle, gpui::EntityId)>,
    parent: Option<LinuxFileDialogParent>,
    cx: &mut gpui::AsyncApp,
) -> LinuxFileDialogResult {
    let name = suggested.to_owned();
    let filters = if extensions.is_empty() {
        Vec::new()
    } else {
        portal_filters(&[(crate::i18n::tr::dialog::file::export_filter(), extensions)])
    };
    run_linux_file_dialog(cx, owner, parent, move |identifier| async move {
        let request = ashpd::desktop::file_chooser::SaveFileRequest::default()
            .identifier(identifier)
            .current_name(name.as_str())
            .filters(filters)
            .send()
            .await
            .map_err(|error| LinuxFileDialogError::Indeterminate(error.to_string()))?;
        portal_file_response(request)
    })
    .await
}

#[cfg(target_os = "linux")]
const FORMAT_CHOICE: &str = "format";

/// A save dialog that asks for the name and, in a format choice, the file
/// type, as the macOS save sheet does. `formats` are (key, label) pairs.
/// Returns the path and the key picked, when the desktop's dialog shows
/// choices.
#[cfg(target_os = "linux")]
pub(crate) async fn save_file_panel_with_format_async(
    suggested: &str,
    directory: Option<std::path::PathBuf>,
    label: &str,
    formats: &[(&'static str, String)],
    initial: &str,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<(std::path::PathBuf, Option<String>)> {
    let (owner, parent) = cx
        .update_root(|root, window, _| {
            (
                (window.window_handle(), root.entity_id()),
                LinuxFileDialogParent::from_window(window),
            )
        })
        .ok()?;
    let name = suggested.to_owned();
    let choice = formats.iter().fold(
        ashpd::desktop::file_chooser::Choice::new(FORMAT_CHOICE, label, initial),
        |choice, (key, label)| choice.insert(key, label),
    );
    let picked = std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = picked.clone();
    let result = run_linux_file_dialog(cx, Some(owner), parent, move |identifier| async move {
        let request = ashpd::desktop::file_chooser::SaveFileRequest::default()
            .identifier(identifier)
            .current_name(name.as_str())
            .current_folder::<&std::path::PathBuf>(directory.as_ref())
            .map_err(|error| LinuxFileDialogError::BeforeDispatch(error.to_string()))?
            .choice(choice)
            .send()
            .await
            .map_err(|error| LinuxFileDialogError::Indeterminate(error.to_string()))?;
        let (result, value) = portal_file_response_and_choice(request, FORMAT_CHOICE);
        if let Ok(mut slot) = slot.lock() {
            *slot = value;
        }
        result
    })
    .await;
    let path = finish_linux_file_dialog(result, Some(owner), cx).await?;
    let value = picked.lock().ok().and_then(|mut value| value.take());
    Some((path, value))
}

#[cfg(target_os = "linux")]
async fn finish_linux_file_dialog(
    result: LinuxFileDialogResult,
    owner: Option<(gpui::AnyWindowHandle, gpui::EntityId)>,
    cx: &mut gpui::AsyncApp,
) -> Option<std::path::PathBuf> {
    match result {
        Ok(path) => path.filter(|_| {
            owner.is_none_or(|(owner, expected_root)| {
                cx.update(|cx| {
                    owner
                        .update(cx, |root, _, _| root.entity_id() == expected_root)
                        .unwrap_or(false)
                })
            })
        }),
        Err(error) => {
            tracing::error!(?error, "native file dialog failed");
            let message = error.message();
            let response = cx.update(|cx| {
                let (owner, expected_root) = owner?;
                owner
                    .update(cx, |root, window, cx| {
                        if root.entity_id() != expected_root {
                            return None;
                        }
                        Some(crate::editor_modal::informational_alert(
                            crate::i18n::tr::dialog::file::unavailable_title(),
                            &message,
                            window,
                            cx,
                        ))
                    })
                    .ok()
                    .flatten()
            });
            if let Some(response) = response {
                let _ = response.await;
            }
            None
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) async fn open_file_panel_async(
    filters: &[(&str, &[&str])],
    directory: Option<std::path::PathBuf>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<std::path::PathBuf> {
    let (owner, parent) = cx
        .update_root(|root, window, _| {
            (
                (window.window_handle(), root.entity_id()),
                LinuxFileDialogParent::from_window(window),
            )
        })
        .ok()?;
    let result = linux_open_file_panel(filters, directory, false, Some(owner), parent, cx).await;
    finish_linux_file_dialog(result, Some(owner), cx).await
}

#[cfg(target_os = "linux")]
pub(crate) async fn open_folder_panel_async(
    directory: Option<std::path::PathBuf>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<std::path::PathBuf> {
    let (owner, parent) = cx
        .update_root(|root, window, _| {
            (
                (window.window_handle(), root.entity_id()),
                LinuxFileDialogParent::from_window(window),
            )
        })
        .ok()?;
    let result = linux_open_file_panel(&[], directory, true, Some(owner), parent, cx).await;
    finish_linux_file_dialog(result, Some(owner), cx).await
}

#[cfg(target_os = "linux")]
pub(crate) async fn open_file_panel_from_app_async(
    filters: &[(&str, &[&str])],
    cx: &mut gpui::AsyncApp,
) -> Option<std::path::PathBuf> {
    let captured = cx.update(|cx| {
        let handle = if let Some(handle) = cx.active_window() {
            handle
        } else {
            if !cx.has_global::<crate::app_windows::AppWindows>()
                || crate::session::RecordingSession::global(cx).read(cx).phase
                    != crate::session::Phase::Idle
            {
                return None;
            }
            let windows = cx.global::<crate::app_windows::AppWindows>();
            if windows.main_hidden_for_picker || !windows.overlays.is_empty() {
                return None;
            }
            let main = windows.main;
            main.update(cx, |_, _, _| ()).ok()?;
            crate::app_windows::show_main_window(cx);
            main.into()
        };
        handle
            .update(cx, |root, window, _| {
                (
                    (window.window_handle(), root.entity_id()),
                    LinuxFileDialogParent::from_window(window),
                )
            })
            .ok()
    });
    let (owner, parent) = captured?;
    let result = linux_open_file_panel(filters, None, false, Some(owner), parent, cx).await;
    finish_linux_file_dialog(result, Some(owner), cx).await
}

/// `save_file_panel_async` parented to the calling window but not owned by
/// it: the chosen path survives that window closing, so the caller must check
/// its own state before using it. With no owner to show an alert in, a failed
/// dialog comes back as a short message for the caller to show; raw portal
/// errors are logged instead.
#[cfg(target_os = "linux")]
pub(crate) async fn save_file_panel_async_unowned(
    suggested: &str,
    extensions: &[&str],
    cx: &mut gpui::AsyncWindowContext,
) -> Result<Option<std::path::PathBuf>, String> {
    let parent = cx
        .update(|window, _| LinuxFileDialogParent::from_window(window))
        .ok()
        .flatten();
    linux_save_file_panel(suggested, extensions, None, parent, cx)
        .await
        .map_err(|error| {
            tracing::error!(?error, "native file dialog failed");
            unowned_dialog_message(&error)
        })
}

#[cfg(any(target_os = "linux", test))]
fn unowned_dialog_message(error: &LinuxFileDialogError) -> String {
    match error {
        LinuxFileDialogError::BeforeDispatch(_) | LinuxFileDialogError::NativeResponse(_) => {
            crate::i18n::tr::dialog::file::unavailable_title().into()
        }
        LinuxFileDialogError::Busy
        | LinuxFileDialogError::Indeterminate(_)
        | LinuxFileDialogError::RestartRequired => error.message(),
    }
}

pub(crate) async fn save_file_panel_async(
    suggested: &str,
    extensions: &[&str],
    _cx: &mut gpui::AsyncWindowContext,
) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let (owner, parent) = _cx
            .update_root(|root, window, _| {
                (
                    (window.window_handle(), root.entity_id()),
                    LinuxFileDialogParent::from_window(window),
                )
            })
            .ok()?;
        let result = linux_save_file_panel(suggested, extensions, Some(owner), parent, _cx).await;
        finish_linux_file_dialog(result, Some(owner), _cx).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        save_file_panel(suggested, extensions)
    }
}

#[cfg(any(target_os = "macos", test))]
struct DockActivationTiming {
    last_show: std::time::Instant,
}

#[cfg(any(target_os = "macos", test))]
impl DockActivationTiming {
    fn new(now: std::time::Instant) -> Self {
        Self { last_show: now }
    }

    fn record_show(&mut self, now: std::time::Instant) {
        self.last_show = now;
    }

    fn hide_delay(&self, now: std::time::Instant) -> std::time::Duration {
        // Tao's macOS dock implementation keeps this gap to prevent duplicate Dock tiles.
        std::time::Duration::from_secs(1)
            .saturating_sub(now.saturating_duration_since(self.last_show))
    }
}

/// Which native material sits behind a window's content.
///
/// `applyMacOSWindowMaterial` in
/// `apps/desktop/src/utils/macos-window-material.ts` picks between exactly
/// these two: `visualSystem = majorVersion >= 26 ? "liquid-glass" :
/// "vibrancy"`. The main window is material `"panel"`, radius 16 on both.
/// `tauri::Window::set_theme`: `None` follows the OS, Light/Dark force
/// `NSAppearanceNameAqua` / `DarkAqua` on that window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForcedAppearance {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialKind {
    /// `NSGlassEffectView`, macOS 26+ only.
    LiquidGlass,
    /// `NSVisualEffectView` with the `windowBackground` material -- the
    /// `setEffects({ effects: [Effect.WindowBackground], ... })` fallback.
    Vibrancy,
}

/// The material [`install_window_material`] actually installed on the main
/// window, so `render` can pick the tint that belongs over it. `None` means
/// the shell paints its opaque `gray-1` self (non-mac, or the install failed).
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowMaterial(pub Option<MaterialKind>);

impl gpui::Global for WindowMaterial {}

#[cfg(any(target_os = "macos", test))]
struct NativeQuitRequests {
    sender: flume::Sender<()>,
    permitted: std::sync::atomic::AtomicBool,
}

#[cfg(any(target_os = "macos", test))]
impl NativeQuitRequests {
    fn new() -> (Self, flume::Receiver<()>) {
        let (sender, receiver) = flume::bounded(1);
        (
            Self {
                sender,
                permitted: std::sync::atomic::AtomicBool::new(false),
            },
            receiver,
        )
    }

    fn permit_exit(&self) {
        self.permitted
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn request(&self) -> bool {
        if self
            .permitted
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return true;
        }
        let _ = self.sender.try_send(());
        false
    }
}

pub fn active_material(cx: &gpui::App) -> Option<MaterialKind> {
    cx.try_global::<WindowMaterial>()
        .and_then(|material| material.0)
}

pub(crate) fn clipboard_file_path(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let path = std::path::absolute(path)
        .map_err(|error| format!("Could not resolve the clipboard file: {error}"))?;
    let metadata = std::fs::metadata(&path)
        .map_err(|error| format!("Could not read the clipboard file: {error}"))?;
    if !metadata.is_file() {
        return Err(crate::i18n::tr::dialog::clipboard::not_a_file().into());
    }
    Ok(path)
}

// Prepares finish in completion order, not click order, so only the newest
// request may write: an older copy finishing late must not replace a newer one.
struct ClipboardWrites {
    latest: std::sync::atomic::AtomicU64,
}

impl ClipboardWrites {
    const fn new() -> Self {
        Self {
            latest: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn request(&self) -> u64 {
        self.latest
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    fn is_current(&self, id: u64) -> bool {
        self.latest.load(std::sync::atomic::Ordering::SeqCst) == id
    }
}

static CLIPBOARD_WRITES: ClipboardWrites = ClipboardWrites::new();

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestImageWrites(pub std::cell::Cell<usize>);

#[cfg(test)]
impl gpui::Global for TestImageWrites {}

pub fn copy_image_to_clipboard(
    path: std::path::PathBuf,
    cx: &gpui::App,
) -> gpui::Task<Result<(), String>> {
    let copy = crate::screenshot_output::clipboard::begin_copy();
    copy_claimed_image_to_clipboard(path, copy, cx)
}

pub fn copy_claimed_image_to_clipboard(
    path: std::path::PathBuf,
    copy: u64,
    cx: &gpui::App,
) -> gpui::Task<Result<(), String>> {
    let copied = try_copy_claimed_image_to_clipboard(path, copy, cx);
    cx.spawn(async move |_| copied.await.map(drop))
}

pub(crate) fn try_copy_claimed_image_to_clipboard(
    path: std::path::PathBuf,
    copy: u64,
    cx: &gpui::App,
) -> gpui::Task<Result<bool, String>> {
    let current = move || crate::screenshot_output::clipboard::is_latest(copy);
    if !current() {
        return gpui::Task::ready(Ok(false));
    }
    try_copy_image_to_clipboard_while(path, cx, current)
}

/// [`copy_image_to_clipboard`] whose write also goes only if `current`,
/// asked right before it, still says so.
pub fn copy_image_to_clipboard_while(
    path: std::path::PathBuf,
    cx: &gpui::App,
    current: impl FnOnce() -> bool + 'static,
) -> gpui::Task<Result<(), String>> {
    let copied = try_copy_image_to_clipboard_while(path, cx, current);
    cx.spawn(async move |_| copied.await.map(drop))
}

fn try_copy_image_to_clipboard_while(
    path: std::path::PathBuf,
    cx: &gpui::App,
    current: impl FnOnce() -> bool + 'static,
) -> gpui::Task<Result<bool, String>> {
    let id = CLIPBOARD_WRITES.request();
    cx.spawn(async move |cx| {
        let image = cx
            .background_executor()
            .spawn(async move {
                let bytes = std::fs::read(&path)
                    .map_err(|error| format!("Could not read the clipboard image: {error}"))?;
                prepare_clipboard_image(bytes)
            })
            .await?;
        cx.update(|cx| {
            if !CLIPBOARD_WRITES.is_current(id) || !current() {
                tracing::debug!("skipping a superseded clipboard image write");
                return Ok(false);
            }
            #[cfg(test)]
            if let Some(writes) = cx.try_global::<TestImageWrites>() {
                writes.0.set(writes.0.get() + 1);
                return Ok(true);
            }
            write_clipboard_image(image, cx).map(|()| true)
        })
    })
}

#[cfg(any(not(target_os = "macos"), test))]
fn confirmation_accepted(result: rfd::MessageDialogResult, accept: &str) -> bool {
    match result {
        rfd::MessageDialogResult::Ok => true,
        rfd::MessageDialogResult::Custom(label) => label == accept,
        _ => false,
    }
}

/// [`alert_dialog`] for a task to await. macOS and Windows show their alert
/// inside the call with its own modal loop, so Cap keeps drawing, and they
/// call it exactly where they always have. Linux waits on a child process
/// (zenity, or Cap's own dialog process) for as long as the dialog is open;
/// doing that on the main thread stops Cap drawing and answering the desktop,
/// which then calls it not responding. There the wait moves to its own thread.
///
/// Cap stays usable while a Linux alert is open, so the same alert asked for
/// again (a second click on Check for updates during a download) is not
/// stacked on top of the one already showing.
pub async fn alert_dialog_async(title: &str, message: &str) {
    #[cfg(target_os = "linux")]
    {
        static OPEN: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
        struct Shown((String, String));
        impl Drop for Shown {
            fn drop(&mut self) {
                if let Ok(mut open) = OPEN.lock() {
                    open.retain(|shown| shown != &self.0);
                }
            }
        }
        let key = (title.to_string(), message.to_string());
        let shown = {
            let Ok(mut open) = OPEN.lock() else {
                return;
            };
            if open.contains(&key) {
                return;
            }
            open.push(key.clone());
            Shown(key)
        };
        let (title, message) = shown.0.clone();
        off_main_thread(move || alert_dialog(&title, &message)).await;
        drop(shown);
    }
    #[cfg(not(target_os = "linux"))]
    alert_dialog(title, message);
}

/// [`confirm_dialog`] for a task to await; see [`alert_dialog_async`].
pub async fn confirm_dialog_async(
    title: &str,
    message: &str,
    accept: &str,
    cancel: &str,
    warning: bool,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        let (title, message, accept, cancel) = (
            title.to_string(),
            message.to_string(),
            accept.to_string(),
            cancel.to_string(),
        );
        off_main_thread(move || confirm_dialog(&title, &message, &accept, &cancel, warning)).await
    }
    #[cfg(not(target_os = "linux"))]
    confirm_dialog(title, message, accept, cancel, warning)
}

/// Runs a blocking dialog on its own thread and awaits its answer. If the
/// thread cannot start, the dialog runs here as it did before. A dialog that
/// ends without an answer counts as dismissed (`T::default()`: no, for a
/// confirmation).
#[cfg(target_os = "linux")]
async fn off_main_thread<T, F>(dialog: F) -> T
where
    T: Default + Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(dialog)));
    let worker_slot = slot.clone();
    let (sender, receiver) = flume::bounded(1);
    let spawned = std::thread::Builder::new()
        .name("cap-dialog".into())
        .spawn(move || {
            let dialog = worker_slot.lock().ok().and_then(|mut slot| slot.take());
            if let Some(dialog) = dialog {
                let _ = sender.send(dialog());
            }
        });
    match spawned {
        Ok(_) => receiver.recv_async().await.unwrap_or_default(),
        Err(error) => {
            tracing::warn!(%error, "could not start the dialog thread; showing the dialog here");
            let dialog = slot.lock().ok().and_then(|mut slot| slot.take());
            dialog.map(|dialog| dialog()).unwrap_or_default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PanelBehavior {
    pub level: isize,
    /// `CanJoinAllSpaces | FullScreenAuxiliary`, so the window follows Spaces
    /// and can sit over another app's fullscreen session.
    pub join_all_spaces: bool,
    /// Borderless NSWindows get a system shadow; the recording controls bar is
    /// drawn shadowless (`.shadow(false)` in the Tauri builder).
    pub shadow: bool,
}

#[cfg(target_os = "macos")]
mod macos_lid;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(target_os = "macos")]
pub(crate) use macos_lid::macos_lid_closed;

/// The app in front when it is not Cap, so focus can go back to it later.
/// macOS only; elsewhere there is nothing to hand back.
pub fn frontmost_other_app() -> Option<i32> {
    #[cfg(target_os = "macos")]
    {
        mac::frontmost_other_app_pid()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Bring the app `pid` to the front again, if Cap is still in front (the user
/// has not moved on to another app meanwhile).
pub fn return_focus_to(pid: i32) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::frontmost_app_pid() == Some(std::process::id() as i32) && mac::activate_app_pid(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        false
    }
}

/// GPUI keeps its own Reduce Motion flag and never reads the OS setting, so
/// every animation ignored it until this fed it in.
pub fn follow_system_reduce_motion(cx: &mut gpui::App) {
    #[cfg(target_os = "macos")]
    mac::follow_system_reduce_motion(cx);
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

pub fn clear_forced_font_smoothing() {
    #[cfg(target_os = "macos")]
    mac::clear_forced_font_smoothing();
}

pub fn macos_major_version() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        static VERSION: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
        *VERSION.get_or_init(read_macos_major_version)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
fn read_macos_major_version() -> Option<u32> {
    let mut buffer = [0u8; 32];
    let mut len = buffer.len();
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return None;
    }
    let version = std::str::from_utf8(buffer.get(..len)?).ok()?;
    parse_macos_major_version(version)
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_major_version(version: &str) -> Option<u32> {
    version
        .trim_end_matches('\0')
        .split('.')
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod macos_version_tests {
    use super::parse_macos_major_version;

    #[test]
    fn parses_macos_major_versions() {
        assert_eq!(parse_macos_major_version("26.0.1\0"), Some(26));
        assert_eq!(parse_macos_major_version("27.0\0"), Some(27));
        assert_eq!(parse_macos_major_version("15.7.2\0"), Some(15));
        assert_eq!(parse_macos_major_version("14.6"), Some(14));
        assert_eq!(parse_macos_major_version(""), None);
        assert_eq!(parse_macos_major_version("beta"), None);
    }
}

#[cfg(target_os = "macos")]
mod macos_exception_guard;

#[cfg(target_os = "macos")]
mod macos_occlusion;

#[cfg(target_os = "macos")]
mod mac {
    // Earlier builds (e8c4cf8911) persisted `AppleFontSmoothing = 0` into Cap's
    // per-app plist, disabling CoreGraphics font smoothing for both GPUI and
    // native AppKit controls. Clear that stale `0` override once per app domain
    // so deliberate per-app overrides (including a later `0`) and the user's
    // global preference stay intact.
    pub fn clear_forced_font_smoothing() {
        use core_foundation::string::CFStringRef;

        unsafe extern "C" {
            static kCFPreferencesCurrentApplication: CFStringRef;
        }

        unsafe {
            clear_forced_font_smoothing_for_app(kCFPreferencesCurrentApplication);
        }
    }

    pub(super) const CLEARED_FONT_SMOOTHING_MARKER_KEY: &str = "CapClearedForcedFontSmoothing";

    pub(super) unsafe fn clear_forced_font_smoothing_for_app(
        application: core_foundation::string::CFStringRef,
    ) {
        use core_foundation::base::{CFType, CFTypeRef, TCFType};
        use core_foundation::boolean::CFBoolean;
        use core_foundation::number::CFNumber;
        use core_foundation::string::{CFString, CFStringRef};

        unsafe extern "C" {
            static kCFPreferencesCurrentUser: CFStringRef;
            static kCFPreferencesAnyHost: CFStringRef;
            fn CFPreferencesCopyValue(
                key: CFStringRef,
                application: CFStringRef,
                user: CFStringRef,
                host: CFStringRef,
            ) -> CFTypeRef;
            fn CFPreferencesSetAppValue(
                key: CFStringRef,
                value: CFTypeRef,
                application: CFStringRef,
            );
            fn CFPreferencesAppSynchronize(application: CFStringRef) -> u8;
        }

        let marker_key = CFString::new(CLEARED_FONT_SMOOTHING_MARKER_KEY);
        let marker = unsafe {
            CFPreferencesCopyValue(
                marker_key.as_concrete_TypeRef(),
                application,
                kCFPreferencesCurrentUser,
                kCFPreferencesAnyHost,
            )
        };
        if !marker.is_null() {
            let marker = unsafe { CFType::wrap_under_create_rule(marker) };
            let already_migrated = marker.downcast::<CFBoolean>().is_some_and(bool::from);
            if already_migrated {
                return;
            }
        }

        let key = CFString::new("AppleFontSmoothing");
        let existing = unsafe {
            CFPreferencesCopyValue(
                key.as_concrete_TypeRef(),
                application,
                kCFPreferencesCurrentUser,
                kCFPreferencesAnyHost,
            )
        };
        if !existing.is_null() {
            let existing = unsafe { CFType::wrap_under_create_rule(existing) };
            let is_forced_zero = existing
                .downcast::<CFNumber>()
                .and_then(|number| number.to_i64())
                == Some(0);
            if is_forced_zero {
                unsafe {
                    CFPreferencesSetAppValue(
                        key.as_concrete_TypeRef(),
                        std::ptr::null(),
                        application,
                    );
                }
            }
        }

        let migrated = CFBoolean::true_value();
        unsafe {
            CFPreferencesSetAppValue(
                marker_key.as_concrete_TypeRef(),
                migrated.as_CFTypeRef(),
                application,
            );
            CFPreferencesAppSynchronize(application);
        }
    }

    pub fn follow_system_reduce_motion(cx: &mut gpui::App) {
        use objc2_app_kit::{
            NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
        };
        use objc2_foundation::{NSNotification, NSOperationQueue};

        let reduce_motion = || {
            let reduce = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
            tracing::debug!(reduce, "system reduce motion");
            reduce
        };
        cx.set_reduce_motion(reduce_motion());

        let (changed, changes) = flume::unbounded::<()>();
        let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
            let _ = changed.send(());
        });
        unsafe {
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            let observer = center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            );
            std::mem::forget(observer);
        }
        cx.spawn(async move |cx| {
            while changes.recv_async().await.is_ok() {
                cx.update(|cx| cx.set_reduce_motion(reduce_motion()));
            }
        })
        .detach();
    }

    use gpui::Window;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Sel};
    use objc2_app_kit::{
        NSApplication, NSDocumentController, NSMenu, NSMenuItem, NSView, NSWindow,
        NSWindowCollectionBehavior,
    };
    use objc2_foundation::{NSObjectNSKeyValueCoding, NSString};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::{ForcedAppearance, MaterialKind, PanelBehavior};

    static NATIVE_QUIT_REQUESTS: std::sync::OnceLock<super::NativeQuitRequests> =
        std::sync::OnceLock::new();

    /// Rows of `menus::build_menus`' Cap and File menus. Both menus are built
    /// from that model in this order, so the positions are fixed.
    const APP_MENU: isize = 0;
    const ABOUT_ROW: isize = 0;
    const UPDATE_ROW: isize = 1;
    const SETTINGS_ROW: isize = 3;
    const FILE_MENU: isize = 1;
    const OPEN_RECENT_ROW: isize = 1;
    const HELP_MENU: isize = 5;
    const FEEDBACK_ROW: isize = 0;

    /// `PredefinedMenuItem::about`, which on macOS is `orderFrontStandardAboutPanelWithOptions:`.
    /// Ordering a window front re-enters gpui's window callbacks, so call it
    /// from a task, never from inside an update.
    pub fn show_about_panel(name: &str, version: &str) {
        use objc2::ClassType;
        use objc2_app_kit::{
            NSAboutPanelOptionApplicationName, NSAboutPanelOptionApplicationVersion,
            NSAboutPanelOptionCredits, NSApplication,
        };
        use objc2_foundation::{MainThreadMarker, NSDictionary, NSString};

        let Some(main_thread) = MainThreadMarker::new() else {
            tracing::error!("The About panel must be shown from the main thread");
            return;
        };
        let name_value = NSString::from_str(name);
        let version_value = NSString::from_str(version);
        let credits = about_credits();

        let keys = unsafe {
            [
                NSAboutPanelOptionApplicationName,
                NSAboutPanelOptionApplicationVersion,
                NSAboutPanelOptionCredits,
            ]
        };
        let values: [&AnyObject; 3] = [
            name_value.as_super(),
            version_value.as_super(),
            credits.as_super(),
        ];
        let options = NSDictionary::from_slices(&keys, &values);

        unsafe {
            NSApplication::sharedApplication(main_thread)
                .orderFrontStandardAboutPanelWithOptions(&options);
        }
    }

    /// Each entry is one centred line. A `Some` URL makes the line a link.
    /// Kept short: a long credits block makes AppKit add a scroll view.
    fn about_credit_lines() -> Vec<(String, Option<&'static str>)> {
        use crate::i18n::tr;
        vec![
            (
                "Copyright \u{a9} 2023-present Cap Software, Inc.".into(),
                None,
            ),
            (
                tr::menu::about::licensed().into(),
                Some("https://github.com/CapSoftware/Cap/blob/main/LICENSE"),
            ),
            (tr::menu::about::website().into(), Some("https://cap.so")),
        ]
    }

    const COMMIT_FONT_SIZE: f64 = 10.0;

    /// The build's commit, when the build recorded one.
    fn commit_line() -> Option<String> {
        option_env!("CAP_BUILD_REVISION").map(|revision| {
            let short = &revision[..revision.len().min(7)];
            format!("{}: {short}", crate::i18n::tr::menu::about::commit())
        })
    }

    fn about_credits() -> Retained<objc2_foundation::NSMutableAttributedString> {
        use objc2::{AnyThread, ClassType};
        use objc2_app_kit::{
            NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
            NSLinkAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
            NSTextAlignment,
        };
        use objc2_foundation::{
            NSAttributedString, NSDictionary, NSMutableAttributedString, NSString, NSURL,
        };

        let style = NSMutableParagraphStyle::new();
        style.setAlignment(NSTextAlignment::Center);
        let centred: &AnyObject = style.as_super();

        let spaced = NSMutableParagraphStyle::new();
        spaced.setAlignment(NSTextAlignment::Center);
        spaced.setParagraphSpacing(12.0);
        let spaced: &AnyObject = spaced.as_super();

        let commit_style = NSMutableParagraphStyle::new();
        commit_style.setAlignment(NSTextAlignment::Center);
        commit_style.setParagraphSpacingBefore(12.0);
        let commit_style: &AnyObject = commit_style.as_super();

        let credits = NSMutableAttributedString::from_nsstring(&NSString::from_str(""));
        let append = |text: &str, link: Option<&str>, paragraph: &AnyObject, subdued: bool| {
            let line_text = NSString::from_str(&format!("{text}\n"));
            let link = link.and_then(|url| NSURL::URLWithString(&NSString::from_str(url)));

            let mut keys: Vec<&NSString> = vec![unsafe { NSParagraphStyleAttributeName }];
            let mut values: Vec<&AnyObject> = vec![paragraph];
            if let Some(link) = link.as_deref() {
                keys.push(unsafe { NSLinkAttributeName });
                values.push(link.as_super());
            }
            let color;
            let font;
            if subdued {
                color = NSColor::tertiaryLabelColor();
                font = NSFont::systemFontOfSize(COMMIT_FONT_SIZE);
                keys.push(unsafe { NSForegroundColorAttributeName });
                values.push(color.as_super());
                keys.push(unsafe { NSFontAttributeName });
                values.push(font.as_super());
            }
            let attributes = NSDictionary::from_slices(&keys, &values);
            let line = unsafe {
                NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    &line_text,
                    Some(&attributes),
                )
            };
            credits.appendAttributedString(&line);
        };

        let lines = about_credit_lines();
        for (index, (text, link)) in lines.iter().enumerate() {
            let paragraph = if index == 0 { spaced } else { centred };
            append(text, *link, paragraph, false);
        }
        if let Some(commit) = commit_line() {
            append(&commit, None, commit_style, true);
        }
        credits
    }

    pub fn patch_standard_application_menu() {
        use objc2::{exception, msg_send, runtime::AnyObject, sel};

        let Some(main_thread) = objc2_foundation::MainThreadMarker::new() else {
            tracing::error!("Cannot patch the application menu off the main thread");
            return;
        };
        let app = NSApplication::sharedApplication(main_thread);
        let Some(main_menu) = app.mainMenu() else {
            tracing::warn!("GPUI did not install an application menu");
            return;
        };
        let Some(app_menu) = main_menu
            .itemAtIndex(APP_MENU)
            .and_then(|item| item.submenu())
        else {
            return;
        };

        // gpui's `validateMenuItem:` answers only "is this action available?",
        // which is always yes for Cap's global listeners -- so AppKit's
        // auto-enable pass overwrites `MenuItem::Action`'s `disabled` every
        // time the menu opens. The model's enabled state has to be
        // authoritative instead, as it already is for the tray menu and for
        // muda.
        app_menu.setAutoenablesItems(false);

        if objc2::available!(macos = 15.0) {
            if let Some(about) = app_menu.itemAtIndex(ABOUT_ROW) {
                set_nsmenu_system_symbol(&about, "info.icon");
            }
            if let Some(settings) = app_menu.itemAtIndex(SETTINGS_ROW) {
                set_nsmenu_system_symbol(&settings, "gear");
                set_nsmenu_item_prefers_visible_image(&settings);
            }
            if let Some(feedback) = main_menu
                .itemAtIndex(HELP_MENU)
                .and_then(|item| item.submenu())
                .and_then(|menu| menu.itemAtIndex(FEEDBACK_ROW))
            {
                set_nsmenu_system_symbol(&feedback, "exclamationmark.bubble");
                set_nsmenu_item_prefers_visible_image(&feedback);
            }
            if let Some(quit) = &app_menu
                .numberOfItems()
                .checked_sub(1)
                .and_then(|index| app_menu.itemAtIndex(index))
            {
                set_nsmenu_system_symbol(quit, "xmark.rectangle");
            }
        }

        let Some(file_menu) = main_menu
            .itemAtIndex(FILE_MENU)
            .and_then(|item| item.submenu())
        else {
            return;
        };

        let has_recent_menu = file_menu.itemAtIndex(OPEN_RECENT_ROW).is_some_and(|item| {
            item.title().isEqualToString(&NSString::from_str(
                crate::i18n::tr::menu::file::open_recent(),
            ))
        });
        if has_recent_menu {
            return;
        }

        if crate::streaming_mode::enabled() {
            let hidden_item = NSMenuItem::new(main_thread);
            hidden_item.setTitle(&NSString::from_str(
                crate::i18n::tr::menu::file::open_recent(),
            ));
            hidden_item.setEnabled(false);
            file_menu.insertItem_atIndex(&hidden_item, OPEN_RECENT_ROW);
            return;
        }

        let recent_menu = NSMenu::new(main_thread);
        recent_menu.setTitle(&NSString::from_str(
            crate::i18n::tr::menu::file::open_recent(),
        ));
        let name = NSString::from_str("NSRecentDocumentsMenu");
        let key = NSString::from_str("menuName");
        let registered = exception::catch(std::panic::AssertUnwindSafe(|| {
            unsafe { recent_menu.setValue_forKey(Some(&*name as &AnyObject), &key) };
        }));
        if let Err(error) = registered {
            tracing::warn!("Could not register Open Recent menu name: {error:?}");
        }

        let recent_item = NSMenuItem::new(main_thread);
        recent_item.setTitle(&NSString::from_str(
            crate::i18n::tr::menu::file::open_recent(),
        ));
        recent_item.setSubmenu(Some(&recent_menu));
        recent_item.setAllowsAutomaticKeyEquivalentLocalization(true);
        file_menu.insertItem_atIndex(&recent_item, OPEN_RECENT_ROW);

        // NSDocumentController owns the recent items and the standard
        // "Clear Menu" validation; it only needs the empty, named submenu.
        let controller = NSDocumentController::sharedDocumentController(main_thread);
        let can_install_menu: bool =
            unsafe { msg_send![&*controller, respondsToSelector: sel!(_installOpenRecentMenus)] };
        // Each menu-bar rebuild creates a fresh named submenu, so bind the
        // controller to this instance. Recent-document updates afterwards are
        // handled by NSDocumentController, not by another install call.
        if can_install_menu {
            unsafe {
                let _: () = msg_send![&*controller, _installOpenRecentMenus];
            }
        } else {
            tracing::warn!("NSDocumentController cannot install the Open Recent menu");
        }
    }

    /// Rewrites the Check for Update row in place. A menu item edited this way
    /// keeps whatever menu the user has open on screen; reinstalling the menu
    /// bar for every download-percentage tick would close it.
    pub fn set_update_menu_item(title: &str, badge: Option<&str>, enabled: bool) {
        use objc2::runtime::AnyClass;
        use objc2_app_kit::NSMenuItemBadge;
        use objc2_foundation::MainThreadMarker;

        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let Some(item) = update_menu_item(main_thread) else {
            tracing::warn!("The update row is missing from the application menu");
            return;
        };
        item.setTitle(&NSString::from_str(title));
        item.setEnabled(enabled);

        // `NSMenuItemBadge` and `setBadge:` are macOS 14+, and objc2's class
        // lookup panics when the class is absent.
        if AnyClass::get(c"NSMenuItemBadge").is_none() {
            return;
        }
        let badge = badge.map(|text| {
            NSMenuItemBadge::initWithString(main_thread.alloc(), &NSString::from_str(text))
        });
        item.setBadge(badge.as_deref());
    }

    fn update_menu_item(
        main_thread: objc2_foundation::MainThreadMarker,
    ) -> Option<Retained<NSMenuItem>> {
        NSApplication::sharedApplication(main_thread)
            .mainMenu()?
            .itemAtIndex(APP_MENU)?
            .submenu()?
            .itemAtIndex(UPDATE_ROW)
    }

    unsafe extern "C-unwind" fn application_should_terminate(
        _: &AnyObject,
        _: Sel,
        _: *mut AnyObject,
    ) -> usize {
        usize::from(
            NATIVE_QUIT_REQUESTS
                .get()
                .is_some_and(|requests| requests.request()),
        )
    }

    /// Must run on the main thread before the run loop starts.
    pub fn install_appkit_exception_guards() {
        super::macos_exception_guard::install();
    }

    const NATIVE_QUIT_DELEGATE_CLASS: &std::ffi::CStr = c"GPUIApplicationDelegate";
    const NATIVE_QUIT_FOREIGN_DELEGATE: &str =
        "Native Quit requires the owned GPUI application delegate";

    // While AppKit key-value-observes the delegate (the Touch Bar finder does,
    // because the delegate is a responder), the object's runtime class is a
    // generated `NSKVONotifying_` subclass. Comparing that class's name failed
    // on those launches and the app quit as soon as it opened, so the delegate
    // is matched by kind and the method goes on the class GPUI registered: one
    // added to the generated subclass would be lost when the observation ends.
    fn native_quit_delegate_class(
        delegate: &AnyObject,
        class_name: &std::ffi::CStr,
    ) -> Result<&'static objc2::runtime::AnyClass, String> {
        let class =
            objc2::runtime::AnyClass::get(class_name).ok_or(NATIVE_QUIT_FOREIGN_DELEGATE)?;
        let owned: bool = unsafe { objc2::msg_send![delegate, isKindOfClass: class] };
        if !owned {
            return Err(NATIVE_QUIT_FOREIGN_DELEGATE.into());
        }
        Ok(class)
    }

    fn add_native_quit_method(class: &objc2::runtime::AnyClass) -> bool {
        use objc2::{ffi, runtime::Imp, sel};

        unsafe {
            let implementation = std::mem::transmute::<
                unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize,
                Imp,
            >(application_should_terminate);
            ffi::class_addMethod(
                class as *const _ as *mut _,
                sel!(applicationShouldTerminate:),
                implementation,
                c"Q@:@".as_ptr(),
            )
            .as_bool()
        }
    }

    pub fn install_native_quit_handler() -> Result<flume::Receiver<()>, String> {
        use objc2::{class, msg_send, sel};
        use objc2_foundation::MainThreadMarker;

        let _main_thread =
            MainThreadMarker::new().ok_or("Native Quit must be installed on the main thread")?;
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let app = app.as_ref().ok_or("NSApplication is unavailable")?;
            let delegate: *mut AnyObject = msg_send![app, delegate];
            let delegate = delegate
                .as_ref()
                .ok_or("Application delegate is unavailable")?;
            let delegate_class = native_quit_delegate_class(delegate, NATIVE_QUIT_DELEGATE_CLASS)?;
            if delegate_class
                .instance_method(sel!(applicationShouldTerminate:))
                .is_some()
            {
                return Err("Application delegate already has a native Quit handler".into());
            }
            let (requests, receiver) = super::NativeQuitRequests::new();
            NATIVE_QUIT_REQUESTS
                .set(requests)
                .map_err(|_| "Native Quit request receiver was already installed")?;
            if !add_native_quit_method(delegate_class) {
                return Err("Could not install the native Quit handler".into());
            }
            Ok(receiver)
        }
    }

    #[cfg(test)]
    mod native_quit_tests {
        use std::{ffi::c_void, ptr};

        use objc2::{
            msg_send,
            rc::Retained,
            runtime::{AnyClass, AnyObject, ClassBuilder, Sel},
            sel,
        };
        use objc2_foundation::NSString;

        use super::{add_native_quit_method, native_quit_delegate_class};

        const DELEGATE: &std::ffi::CStr = c"CapNativeQuitTestDelegate";

        type ChangeHandler = unsafe extern "C-unwind" fn(
            *mut AnyObject,
            Sel,
            *mut AnyObject,
            *mut AnyObject,
            *mut AnyObject,
            *mut c_void,
        );

        unsafe extern "C-unwind" fn ignore_change(
            _: *mut AnyObject,
            _: Sel,
            _: *mut AnyObject,
            _: *mut AnyObject,
            _: *mut AnyObject,
            _: *mut c_void,
        ) {
        }

        fn register(name: &std::ffi::CStr, superclass: &AnyClass) -> &'static AnyClass {
            ClassBuilder::new(name, superclass).unwrap().register()
        }

        fn observer() -> Retained<AnyObject> {
            let mut builder = ClassBuilder::new(
                c"CapNativeQuitTestObserver",
                AnyClass::get(c"NSObject").unwrap(),
            )
            .unwrap();
            unsafe {
                builder.add_method(
                    sel!(observeValueForKeyPath:ofObject:change:context:),
                    ignore_change as ChangeHandler,
                );
                msg_send![builder.register(), new]
            }
        }

        fn responds_to_quit(object: &AnyObject) -> bool {
            unsafe { msg_send![object, respondsToSelector: sel!(applicationShouldTerminate:)] }
        }

        #[test]
        fn a_delegate_appkit_is_observing_still_gets_the_quit_handler() {
            let responder = AnyClass::get(c"NSResponder").expect("AppKit is not loaded");
            let class = register(DELEGATE, responder);
            let delegate: Retained<AnyObject> = unsafe { msg_send![class, new] };
            let observer = observer();
            let key_path = NSString::from_str("nextResponder");

            let _: () = unsafe {
                msg_send![
                    &*delegate,
                    addObserver: &*observer,
                    forKeyPath: &*key_path,
                    options: 0usize,
                    context: ptr::null_mut::<c_void>(),
                ]
            };
            let runtime_class = delegate.class().name().to_string_lossy().into_owned();
            assert_eq!(runtime_class, "NSKVONotifying_CapNativeQuitTestDelegate");

            let resolved = native_quit_delegate_class(&delegate, DELEGATE).unwrap();
            assert_eq!(resolved.name(), DELEGATE);
            assert!(!responds_to_quit(&delegate));
            assert!(add_native_quit_method(resolved));
            assert!(responds_to_quit(&delegate));

            let _: () = unsafe {
                msg_send![&*delegate, removeObserver: &*observer, forKeyPath: &*key_path]
            };
            assert_eq!(delegate.class().name(), DELEGATE);
            assert!(responds_to_quit(&delegate));
            let reply: usize = unsafe {
                msg_send![&*delegate, applicationShouldTerminate: ptr::null_mut::<AnyObject>()]
            };
            assert_eq!(reply, 0);

            let subclass = register(c"CapNativeQuitTestDelegateSubclass", class);
            let inherited: Retained<AnyObject> = unsafe { msg_send![subclass, new] };
            assert_eq!(
                native_quit_delegate_class(&inherited, DELEGATE).map(AnyClass::name),
                Ok(DELEGATE)
            );
        }

        #[test]
        fn another_delegate_is_refused() {
            let foreign: Retained<AnyObject> =
                unsafe { msg_send![AnyClass::get(c"NSResponder").unwrap(), new] };
            assert!(native_quit_delegate_class(&foreign, c"NSWindow").is_err());
            assert!(native_quit_delegate_class(&foreign, c"CapNativeQuitNoSuchClass").is_err());
        }
    }

    pub fn permit_native_quit() {
        if let Some(requests) = NATIVE_QUIT_REQUESTS.get() {
            requests.permit_exit();
        }
    }

    pub fn apply_window_theme(window: &Window, appearance: ForcedAppearance) {
        if let Some(native) = native_window(window) {
            apply_native_window_theme(&native, appearance);
        }
    }

    pub fn apply_window_theme_deferred(
        window: &Window,
        appearance: ForcedAppearance,
        executor: &gpui::ForegroundExecutor,
    ) {
        let Some(native) = native_window(window) else {
            return;
        };
        // AppKit synchronously invokes GPUI's appearance callback from setAppearance.
        executor
            .spawn(async move { apply_native_window_theme(&native, appearance) })
            .detach();
    }

    fn apply_native_window_theme(native: &NativeWindow, appearance: ForcedAppearance) {
        use objc2_app_kit::{
            NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        };

        let named = match appearance {
            ForcedAppearance::System => None,
            ForcedAppearance::Light => {
                NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua })
            }
            ForcedAppearance::Dark => {
                NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua })
            }
        };
        NSAppearanceCustomization::setAppearance(&*native.0, named.as_deref());
    }

    pub fn window_is_dark(window: &Window) -> Option<bool> {
        use objc2_app_kit::{
            NSAppearanceCustomization, NSAppearanceNameAccessibilityHighContrastDarkAqua,
            NSAppearanceNameAccessibilityHighContrastVibrantDark, NSAppearanceNameDarkAqua,
            NSAppearanceNameVibrantDark,
        };

        let ns = ns_window(window)?;
        let effective = NSAppearanceCustomization::effectiveAppearance(&*ns);
        let name = effective.name();
        Some(unsafe {
            name.isEqualToString(NSAppearanceNameDarkAqua)
                || name.isEqualToString(NSAppearanceNameVibrantDark)
                || name.isEqualToString(NSAppearanceNameAccessibilityHighContrastDarkAqua)
                || name.isEqualToString(NSAppearanceNameAccessibilityHighContrastVibrantDark)
        })
    }

    /// `NS_GLASS_EFFECT_VIEW_STYLE_REGULAR` in
    /// `apps/desktop/src-tauri/src/platform/macos/mod.rs`. The main window
    /// takes the `SystemManaged` path, which is `setStyle:` and nothing else:
    /// the always-active pin (`setState:` / `setActive:` probing) is for the
    /// *other* Cap windows and is deliberately not reproduced here.
    const NS_GLASS_EFFECT_VIEW_STYLE_REGULAR: isize = 0;

    /// The corner radius AppKit gives a titled window's own frame (its edge
    /// highlight and shadow) on macOS 26 and 27, with or without a toolbar:
    /// measured with `-[NSWindow _cornerRadius]` on 27.0 (read once by hand,
    /// never at runtime: it is private).
    const TITLED_WINDOW_RADIUS: f64 = 16.;

    /// `LIQUID_GLASS_IDENTIFIER`, kept byte-identical to the Tauri app so the
    /// two view hierarchies read the same in a debugger.
    const LIQUID_GLASS_IDENTIFIER: &str = "so.cap.liquid-glass-background";

    /// `NSViewWidthSizable | NSViewHeightSizable` -- the mask the Tauri glass
    /// view gets (`setAutoresizingMask: 18usize`), which is what makes the
    /// material track the 330x395 <-> 600x660 resize animation.
    const NS_VIEW_WIDTH_HEIGHT_SIZABLE: usize = 2 | 16;

    /// Put the window's native material behind gpui's content.
    ///
    /// This is `apply_liquid_glass_background_inner(.., SystemManaged)` from
    /// `platform/macos/mod.rs` plus the vibrancy fallback
    /// `macos-window-material.ts` reaches for when the glass class is missing,
    /// translated to the one gpui window we own. gpui's `contentView` is a
    /// plain AppKit container with the Metal-backed view added as a subview
    /// (`gpui_macos::window`), exactly the shape the Tauri code assumes, so
    /// the material goes in underneath it with `NSWindowBelow`.
    ///
    /// Takes the retained [`NativeWindow`] rather than a `&Window` for the
    /// same reason [`place_overlay_panel`] does, and more so: subview
    /// insertion and content-layer mutation synchronously re-enter gpui's own
    /// window callbacks, so this must run with no gpui borrow held.
    ///
    /// Everything here is plain AppKit/Core Animation. No occlusion SPI, no
    /// CGS, no `setState:`/`setActive:` probing -- see the comment in
    /// `apply_liquid_glass_background_inner` for what that cost the shipping
    /// app.
    pub fn install_window_material(native: &NativeWindow, radius: f64) -> Option<MaterialKind> {
        use objc2::{msg_send, runtime::AnyClass, sel};
        use objc2_app_kit::{
            NSAutoresizingMaskOptions, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
            NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
        };
        use objc2_foundation::{MainThreadMarker, NSString};

        // Every caller is on gpui's foreground executor, which is the main
        // thread -- `NSVisualEffectView` is main-thread-only and objc2 wants
        // that proven.
        let mtm = MainThreadMarker::new()?;
        let content_view = native.0.contentView()?;

        // A titled window keeps its frame's own corners whatever we draw, so
        // a material or clip with any other radius leaves that frame showing
        // as a second edge just outside the content's corners. Titled windows
        // always take the frame's radius; borderless panels keep theirs.
        const TITLED: usize = 1 << 0;
        let mask: usize = unsafe { msg_send![&*native.0, styleMask] };
        let radius = if mask & TITLED != 0 && (radius - TITLED_WINDOW_RADIUS).abs() > 0.5 {
            tracing::warn!(
                asked = radius,
                used = TITLED_WINDOW_RADIUS,
                "a titled window's material follows the window's own corners"
            );
            TITLED_WINDOW_RADIUS
        } else {
            radius
        };

        // Clip the content view to the window's corner radius so the material
        // below cannot paint a square corner outside the shell's own rounded
        // quad. The curve must stay CIRCULAR (the layer default): gpui quads
        // round with circular arcs, and a `continuous` (squircle) clip bulges
        // outside a circular arc of the same radius along the corner
        // diagonals -- the material showed through that crescent as the
        // settings window's white bleed at every corner in dark mode (worst
        // at the bottom, where nothing overlaps it). Radius must match what
        // the window's root element draws, not what looks close.
        content_view.setWantsLayer(true);
        let set_clip_radius = |radius: f64| unsafe {
            let layer: *mut AnyObject = msg_send![&*content_view, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setCornerRadius: radius];
                let _: () = msg_send![layer, setMasksToBounds: true];
            }
        };
        set_clip_radius(16.0);

        let bounds = content_view.bounds();

        // `CAP_GPUI_MATERIAL=none|vibrancy`: bisect hooks for the chrome
        // screenshots -- `none` keeps only the squircle clip (no material
        // view), `vibrancy` skips the glass branch and takes the pre-26
        // fallback. Unset means the real recipe.
        let material_override = std::env::var("CAP_GPUI_MATERIAL").ok();
        if material_override.as_deref() == Some("none") {
            return None;
        }

        // `NSGlassEffectView` exists only on macOS 26+; its absence is what
        // sends `macos-window-material.ts` down the vibrancy branch.
        if material_override.as_deref() != Some("vibrancy")
            && let Some(glass_class) = AnyClass::get(c"NSGlassEffectView")
        {
            unsafe {
                let glass: *mut AnyObject = msg_send![glass_class, alloc];
                let glass: *mut AnyObject = msg_send![glass, initWithFrame: bounds];
                if let Some(glass) = Retained::from_raw(glass) {
                    set_clip_radius(radius);
                    let identifier = NSString::from_str(LIQUID_GLASS_IDENTIFIER);
                    let _: () = msg_send![&*glass, setIdentifier: &*identifier];

                    let responds: bool =
                        msg_send![&*glass, respondsToSelector: sel!(setCornerRadius:)];
                    if responds {
                        let _: () = msg_send![&*glass, setCornerRadius: radius];
                    }

                    let _: () = msg_send![&*glass, setStyle: NS_GLASS_EFFECT_VIEW_STYLE_REGULAR];
                    let _: () =
                        msg_send![&*glass, setAutoresizingMask: NS_VIEW_WIDTH_HEIGHT_SIZABLE];
                    let _: () = msg_send![
                        &*content_view,
                        addSubview: &*glass,
                        positioned: NSWindowOrderingMode::Below,
                        relativeTo: std::ptr::null_mut::<AnyObject>(),
                    ];
                    return Some(MaterialKind::LiquidGlass);
                }
            }
        }

        // The pre-macOS-26 fallback: `setEffects({ effects:
        // [Effect.WindowBackground], state: FollowsWindowActiveState, radius:
        // 16 })`. Tauri's `Effect.WindowBackground` is `NSVisualEffectMaterial`
        // `windowBackground` (12) blended behind the window; the radius is
        // already covered by the content-view squircle clip above.
        let vibrancy = NSVisualEffectView::initWithFrame(mtm.alloc(), bounds);
        vibrancy.setMaterial(NSVisualEffectMaterial::WindowBackground);
        vibrancy.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        vibrancy.setState(NSVisualEffectState::FollowsWindowActiveState);
        vibrancy.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        content_view.addSubview_positioned_relativeTo(&vibrancy, NSWindowOrderingMode::Below, None);
        Some(MaterialKind::Vibrancy)
    }

    /// Repair gpui's per-window display link on macOS 26.
    ///
    /// gpui only starts a window's CVDisplayLink when `occlusionState()`
    /// contains the documented `NSWindowOcclusionStateVisible` bit (`0x2`).
    /// On macOS 26 AppKit reports visible windows with a new undocumented bit
    /// (`0x2000`) and, for windows like ours, no longer sets `0x2` -- so no
    /// window in this app ever got a frame callback: first paint only, then
    /// frozen (bar timer stuck on "Starting", camera preview never showing a
    /// frame). Verified empirically via `window_diagnostics`.
    ///
    /// The shim overrides `occlusionState` on gpui's own window subclasses
    /// (`GPUIWindow`, `GPUIPanel`) to OR the documented bit back in whenever
    /// AppKit reports any visibility at all (on macOS 27+, only on a window
    /// that is ordered in). gpui's gate then passes and its own occlusion
    /// handling keeps working (a truly occluded window still reports 0 and, on
    /// macOS 27+, an ordered-out one keeps its raw state, so both stop their
    /// link). Remove when the gpui pin understands the macOS 26 bit.
    ///
    /// Call once, before any window opens; [`kick_display_link`] re-fires the
    /// (self-delegating) occlusion handler for windows that opened before the
    /// state ever changed.
    pub fn install_occlusion_shim() {
        super::macos_occlusion::install();

        // Same per-class, retried-from-the-same-spots lifecycle, so it rides
        // along here.
        install_frame_constraint_shim();
    }

    /// Let windows cover the menu bar.
    ///
    /// AppKit's `constrainFrameRect:toScreen:` pushes any titled window below
    /// the menu bar -- and gpui's windows all carry `NSTitledWindowMask`, even
    /// `WindowKind::PopUp` panels. A fullscreen target-select overlay set to
    /// cover the display therefore lands 33pt down (and hangs 33pt off the
    /// bottom). The Tauri app never sees this because tao's `NSWindow`
    /// subclass overrides the method to return the rect unchanged; this shim
    /// gives gpui's window classes the same override.
    fn install_frame_constraint_shim() {
        use objc2::ffi::class_addMethod;
        use objc2_foundation::NSRect;

        unsafe extern "C-unwind" fn constrain_shim(
            _this: *mut AnyObject,
            _sel: Sel,
            frame: NSRect,
            _screen: *mut AnyObject,
        ) -> NSRect {
            frame
        }

        for name in ["GPUIWindow", "GPUIPanel"] {
            let Some(class) = objc2::runtime::AnyClass::get(match name {
                "GPUIWindow" => c"GPUIWindow",
                "GPUIPanel" => c"GPUIPanel",
                _ => continue,
            }) else {
                continue;
            };
            let added = unsafe {
                class_addMethod(
                    (class as *const objc2::runtime::AnyClass).cast_mut(),
                    objc2::sel!(constrainFrameRect:toScreen:),
                    std::mem::transmute::<
                        unsafe extern "C-unwind" fn(
                            *mut AnyObject,
                            Sel,
                            NSRect,
                            *mut AnyObject,
                        ) -> NSRect,
                        objc2::runtime::Imp,
                    >(constrain_shim),
                    c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{CGRect={CGPoint=dd}{CGSize=dd}}@".as_ptr(),
                )
            };
            if added.as_bool() {
                tracing::info!("installed frame-constraint shim on {name}");
            }
        }
    }

    /// Re-run gpui's occlusion handler so a window whose display link never
    /// started (see [`install_occlusion_shim`]) evaluates the gate again. gpui
    /// windows are their own delegate, so the selector lives on the window.
    pub fn kick_display_link(window: &Window) {
        // No native window, nothing to kick: the process-wide shim waits
        // for a real window.
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        install_occlusion_shim();
        rerun_occlusion_handler(&ns_window);
    }

    fn rerun_occlusion_handler(ns_window: &NSWindow) {
        unsafe {
            let _: () = objc2::msg_send![ns_window, windowDidChangeOcclusionState: std::ptr::null_mut::<AnyObject>()];
        }
    }

    /// Where the shim reports an ordered-out window as hidden (so its link
    /// stops), every native show re-runs the gate rather than trusting AppKit
    /// to post an occlusion change for the window coming back.
    fn rerun_occlusion_handler_after_show(ns_window: &NSWindow) {
        if super::macos_occlusion::ordered_out_windows_keep_raw_state() {
            rerun_occlusion_handler(ns_window);
        }
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowLevelForKey(key: i32) -> i32;
        fn CGShieldingWindowLevel() -> i32;
        fn CGPreflightScreenCaptureAccess() -> bool;
    }

    /// The level the recording controls bar runs at.
    ///
    /// `windows.rs` computes this as `CGWindowLevelForKey(10)` under a constant
    /// it names `kCGMaximumWindowLevelKey` -- but key 10 is actually
    /// `kCGModalPanelWindowLevelKey` (maximum is 14), so the Tauri bar really
    /// runs at level 8, not the maximum. Reproduced verbatim: parity with the
    /// shipping app beats fixing its constant from over here.
    pub fn recording_controls_level() -> isize {
        unsafe { CGWindowLevelForKey(10) as isize }
    }

    /// `TELEPROMPTER_PANEL_LEVEL` in `windows.rs`, spelled there as
    /// `MAIN_PANEL_LEVEL + 1` -- i.e. 101, one step above the main window, so
    /// the script stays over the app being read from. Applied by
    /// `set_teleprompter_window_level(true)`, which the route calls once on
    /// mount; the `false` branch (back to `NSNormalWindowLevel`) has no caller
    /// and is not reproduced.
    ///
    /// A literal rather than a `CGWindowLevelForKey` lookup because that is
    /// what the constant is over there: `pub const TELEPROMPTER_PANEL_LEVEL:
    /// NSWindowLevel = MAIN_PANEL_LEVEL + 1`.
    pub fn teleprompter_level() -> isize {
        super::MAIN_WINDOW_LEVEL + 1
    }

    /// The target picker runs at the screen saver level
    /// (`kCGScreenSaverWindowLevelKey`, 1000). It has to clear the menu bar
    /// (#1852) and also apps whose full-screen view is an ordinary window just
    /// below that, like Adobe Premiere Pro at level 999 (#5008).
    pub fn target_overlay_level() -> isize {
        unsafe { CGWindowLevelForKey(13) as isize }
    }

    /// The screenshot pickers' level. Shielding, above every window (menus
    /// and other apps' floating panels included), as the reference; until
    /// Screen Recording is granted they keep the recording pickers' level so
    /// the system's prompt can show over them. Anything that must sit over a
    /// screenshot picker goes above this.
    pub fn screenshot_picker_level() -> isize {
        let shielding = unsafe { CGShieldingWindowLevel() } as isize;
        let granted = unsafe { CGPreflightScreenCaptureAccess() };
        crate::platform::picker_level_for(true, granted, shielding, target_overlay_level())
    }

    /// Where an Area overlay kept on screen as the recording outline goes once
    /// the recording starts: the level every overlay had before #1852, one
    /// below the recording controls bar (and the camera bubble), so the
    /// stacking while recording is unchanged.
    pub fn recording_area_level() -> isize {
        recording_controls_level() - 1
    }

    /// Cap windows that float over every app and the menu bar but step under
    /// the capture picker (pins, and the screenshot cards while a picker or
    /// History is up): the status item level (25), and never at or above the
    /// picker. Pop-up menus (101) stay over them, so their own menus show.
    /// Pinned to the status level rather than following the picker, which
    /// #5035 raised to 1000 over full-screen apps.
    pub fn under_picker_level() -> isize {
        let status = unsafe { CGWindowLevelForKey(9) as isize };
        status.min(target_overlay_level() - 1)
    }

    /// Set a panel's level outright, lowering it if needed. Same task-only rule
    /// as every other ordering call here.
    pub fn set_panel_level(native: &NativeWindow, level: isize) {
        if native.0.level() != level {
            native.0.setLevel(level);
        }
    }

    /// A retained `NSWindow` that can outlive a `&Window` borrow -- what
    /// [`place_overlay_panel`] operates on.
    pub struct NativeWindow(Retained<NSWindow>);

    /// The retained `NSWindow` behind a gpui window, for AppKit calls that
    /// must run *outside* any gpui update (see [`place_overlay_panel`]).
    pub fn native_window(window: &Window) -> Option<NativeWindow> {
        ns_window(window).map(NativeWindow)
    }

    /// Re-assert the buttonless style mask the main window was created with,
    /// [`BORDERLESS_STYLE_MASK`]. During the recording flow -- after the hidden main
    /// window's `orderOut:` and the in-process ScreenCaptureKit start -- macOS
    /// 26 adds `NSMiniaturizableWindowMask` to the hidden window on its own
    /// (no app or gpui code writes the mask), which materializes all three
    /// standard titlebar buttons on top of the hand-drawn lights. Setting the
    /// mask back tears the buttons down. [`lock_borderless_style`] refuses
    /// the writes that go through `setStyleMask:`; this stays as the backstop
    /// for any that don't. Same borrow rule as [`show_native`]: call from a
    /// task, never inside a gpui update.
    pub fn restore_borderless_style(native: &NativeWindow) {
        use objc2::msg_send;
        unsafe {
            let mask: usize = msg_send![&*native.0, styleMask];
            if mask != BORDERLESS_STYLE_MASK {
                tracing::info!(mask, "clearing foreign style-mask bits on the main window");
                let _: () = msg_send![&*native.0, setStyleMask: BORDERLESS_STYLE_MASK];
            }
        }
    }

    /// `NSTitledWindowMask | NSWindowStyleMaskNonactivatingPanel |
    /// NSFullSizeContentViewWindowMask`: what gpui's `titlebar: None` and
    /// `WindowKind::PopUp` create the main window with. Dropping the
    /// non-activating bit takes the window off other apps' fullscreen Spaces.
    const BORDERLESS_STYLE_MASK: usize = (1 << 0) | (1 << 7) | (1 << 15);

    static STYLE_MASK_LOCK_KEY: u8 = 0;
    static SET_STYLE_MASK_SUPER: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();

    /// Pin the main window to its buttonless style mask by refusing every
    /// later `setStyleMask:` that asks for something else.
    ///
    /// The thumbnail sweep's in-process ScreenCaptureKit capture at launch
    /// makes ReplayKit run `-[RPScreenRecorder setWindowRotationLocked:]` on
    /// the main queue, and that calls `setStyleMask:` on every app window to
    /// add `NSResizableWindowMask` (`0x8001` -> `0x8009`, caught with a
    /// `setStyleMask:` override logging `callStackSymbols`). AppKit then
    /// materializes all three standard titlebar buttons next to the
    /// hand-drawn close light until [`restore_borderless_style`] runs at the
    /// end of the sweep. Rejecting the write here means the buttons are never
    /// built.
    ///
    /// The override goes on the window's class, so it sees every
    /// `GPUIPanel`; windows without the lock pass straight through to the
    /// inherited implementation.
    pub fn lock_borderless_style(native: &NativeWindow) {
        use objc2::{ffi, msg_send, runtime::AnyClass};

        unsafe extern "C-unwind" fn guarded_set_style_mask(
            this: *mut AnyObject,
            sel: Sel,
            mask: usize,
        ) {
            let Some(&(_, imp)) = SET_STYLE_MASK_SUPER.get() else {
                return;
            };
            let locked = unsafe {
                ffi::objc_getAssociatedObject(this.cast(), (&raw const STYLE_MASK_LOCK_KEY).cast())
            };
            let mask = if locked.is_null() || mask == BORDERLESS_STYLE_MASK {
                mask
            } else {
                tracing::info!(mask, "kept the main window's borderless style mask");
                BORDERLESS_STYLE_MASK
            };
            let imp: unsafe extern "C-unwind" fn(*mut AnyObject, Sel, usize) =
                unsafe { std::mem::transmute(imp) };
            unsafe { imp(this, sel, mask) };
        }

        unsafe {
            let class: *const AnyClass = msg_send![&*native.0, class];
            let sel = objc2::sel!(setStyleMask:);
            let &(installed_on, _) = SET_STYLE_MASK_SUPER.get_or_init(|| {
                let superclass = ffi::class_getSuperclass(class.cast());
                let Some(imp) =
                    ffi::method_getImplementation(ffi::class_getInstanceMethod(superclass, sel))
                else {
                    tracing::warn!(
                        "no inherited setStyleMask: for the main window style-mask lock"
                    );
                    return (0, 0);
                };

                let added = ffi::class_addMethod(
                    class.cast_mut().cast(),
                    sel,
                    std::mem::transmute::<
                        unsafe extern "C-unwind" fn(*mut AnyObject, Sel, usize),
                        objc2::runtime::Imp,
                    >(guarded_set_style_mask),
                    c"v@:Q".as_ptr(), // (void)
                )
                .as_bool();

                if !added {
                    tracing::warn!("could not install the main window style-mask lock");
                    return (0, 0);
                }
                (class as usize, imp as usize)
            });
            if installed_on != class as usize {
                return;
            }
            let marker: *mut AnyObject = msg_send![objc2::class!(NSNull), null];
            ffi::objc_setAssociatedObject(
                (&*native.0 as *const NSWindow).cast_mut().cast(),
                (&raw const STYLE_MASK_LOCK_KEY).cast(),
                marker.cast(),
                ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
            );
        }
    }

    pub fn remove_popup_window_chrome(native: &NativeWindow) {
        use objc2::msg_send;

        const TITLED: usize = 1 << 0;

        unsafe {
            let mask: usize = msg_send![&*native.0, styleMask];
            let borderless = mask & !TITLED;
            if mask != borderless {
                let _: () = msg_send![&*native.0, setStyleMask: borderless];
            }
        }
    }

    /// Dev probe (`CAP_GPUI_DEBUG_LIGHTS=1`): the window's style mask plus
    /// which standard titlebar buttons AppKit has materialized. Read-only
    /// `msg_send`s, safe inside a gpui update.
    pub fn debug_titlebar_state(window: &Window) -> Option<String> {
        use objc2::msg_send;
        let ns = ns_window(window)?;
        unsafe {
            let mask: usize = msg_send![&*ns, styleMask];
            let close: *mut AnyObject = msg_send![&*ns, standardWindowButton: 0usize];
            let min: *mut AnyObject = msg_send![&*ns, standardWindowButton: 1usize];
            let zoom: *mut AnyObject = msg_send![&*ns, standardWindowButton: 2usize];
            let visible: bool = msg_send![&*ns, isVisible];
            Some(format!(
                "mask={mask:#x} visible={visible} close={} min={} zoom={}",
                !close.is_null(),
                !min.is_null(),
                !zoom.is_null()
            ))
        }
    }

    /// Everything that puts a target-select overlay onto its display: frame,
    /// level, Spaces behavior, no shadow, ordered front without focus.
    ///
    /// The rect comes in as CoreGraphics coordinates -- global, top-left
    /// origin, y down, points, exactly what `scap_targets` reports for a
    /// display (`CGDisplayBounds`). Not gpui `WindowBounds`: gpui's macOS
    /// origin math is display-relative and disagrees with its own `bounds()`
    /// getter by the window height, so a window asked to cover a display lands
    /// a screenful away. AppKit's coordinates are unambiguous, so the frame is
    /// set here instead. The window frame equals the content rect for our
    /// windows -- gpui gives titlebar-less windows `NSFullSizeContentView`.
    ///
    /// Takes the retained [`NativeWindow`] rather than `&Window` because
    /// `setFrame:` and `orderFrontRegardless` synchronously re-enter gpui's
    /// own move/resize/frame callbacks, which need the App RefCell -- so the
    /// caller must run this with no gpui borrow held (a spawned task, not a
    /// window update; running it inside one logs "RefCell already borrowed"
    /// and the callbacks are dropped).
    pub fn place_overlay_panel(
        native: &NativeWindow,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        level: isize,
    ) {
        use objc2_foundation::{NSPoint, NSRect, NSSize};

        let ns_window = &native.0;
        // AppKit's global space has its origin at the bottom-left of the
        // primary display (`CGMainDisplayID`, which is what
        // `scap_targets::Display::primary` wraps); CG's is that display's
        // top-left.
        let primary_height = scap_targets::Display::primary()
            .logical_size()
            .map(|size| size.height())
            .unwrap_or(height);
        let appkit_y = primary_height - (y + height);

        ns_window.setFrame_display(
            NSRect::new(NSPoint::new(x, appkit_y), NSSize::new(width, height)),
            true,
        );
        apply_fullscreen_overlay_behavior(ns_window);
        ns_window.setLevel(level);
        // `.shadow(false)` in the Tauri builder.
        ns_window.setHasShadow(false);
        ns_window.setAnimationBehavior(objc2_app_kit::NSWindowAnimationBehavior::None);
        ns_window.orderFrontRegardless();
    }

    /// A placed panel made fully clear, or opaque again, through the window
    /// server. Two such flips in one turn land on the same screen refresh.
    pub fn set_panel_clear(native: &NativeWindow, clear: bool) {
        native.0.setAlphaValue(if clear { 0. } else { 1. });
    }

    /// Shows a panel with `show`, fading it in from transparent through the
    /// window server on the cubic bezier `curve`. The compositor runs the
    /// fade at the display's rate from the moment it starts; one drawn frame
    /// by frame starts late on a newly shown window and drops frames while
    /// the window server is busy grabbing.
    pub fn fade_in_native(
        native: &NativeWindow,
        duration: std::time::Duration,
        curve: (f32, f32, f32, f32),
        show: impl FnOnce(),
    ) {
        use objc2::{class, msg_send};
        let ns_window = &native.0;
        ns_window.setAlphaValue(0.);
        show();
        let (x1, y1, x2, y2) = curve;
        let timing =
            objc2_quartz_core::CAMediaTimingFunction::functionWithControlPoints(x1, y1, x2, y2);
        unsafe {
            let context_class = class!(NSAnimationContext);
            let _: () = msg_send![context_class, beginGrouping];
            let context: *mut AnyObject = msg_send![context_class, currentContext];
            if !context.is_null() {
                let _: () = msg_send![context, setDuration: duration.as_secs_f64()];
                let _: () = msg_send![context, setTimingFunction: &*timing];
            }
            let animator: *mut AnyObject = msg_send![&**ns_window, animator];
            if animator.is_null() {
                ns_window.setAlphaValue(1.);
            } else {
                let _: () = msg_send![animator, setAlphaValue: 1.0f64];
            }
            let _: () = msg_send![context_class, endGrouping];
        }
    }

    /// The window's raw AppKit frame (bottom-left origin). The dev-restore
    /// snapshot stores frames in AppKit coordinates and hands them straight
    /// back to [`set_window_frame`], so the roundtrip needs no flip math and
    /// cannot drift. A plain getter, safe inside a gpui update.
    pub fn window_frame(native: &NativeWindow) -> (f64, f64, f64, f64) {
        let frame = native.0.frame();
        (
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        )
    }

    /// The visible frame (menu bar and Dock excluded) of the screen the window
    /// is on, in the same AppKit coordinates as [`window_frame`].
    pub fn window_visible_frame(native: &NativeWindow) -> Option<(f64, f64, f64, f64)> {
        use objc2::{msg_send, runtime::AnyObject};
        use objc2_foundation::NSRect;

        // Raw messages: the typed `NSScreen` binding needs a feature that
        // would pull in a second objc2-app-kit build.
        let screen: *mut AnyObject = unsafe { msg_send![&*native.0, screen] };
        if screen.is_null() {
            return None;
        }
        let visible: NSRect = unsafe { msg_send![screen, visibleFrame] };
        Some((
            visible.origin.x,
            visible.origin.y,
            visible.size.width,
            visible.size.height,
        ))
    }

    /// Counterpart of [`window_frame`]: `setFrame:display:` with the captured
    /// AppKit rect, no coordinate conversion. Same borrow rule as
    /// [`place_overlay_panel`] -- `setFrame:` synchronously re-enters gpui's
    /// own window callbacks, so call from a task, never inside an update.
    pub fn set_window_frame(native: &NativeWindow, x: f64, y: f64, width: f64, height: f64) {
        use objc2_foundation::{NSPoint, NSRect, NSSize};

        native.0.setFrame_display(
            NSRect::new(NSPoint::new(x, y), NSSize::new(width, height)),
            true,
        );
    }

    /// Whether a saved AppKit frame still lands on a connected display.
    ///
    /// A frame captured while an external monitor was attached keeps that
    /// monitor's coordinates after it is unplugged, and `setFrame:` will
    /// happily place a window at x=2519 on a 1512pt-wide laptop screen: the
    /// window is then live, ordered front and completely invisible, which
    /// reads as "the app opens and disappears". Raw messages rather than
    /// `objc2_app_kit::NSScreen` for the same reason as `mainScreen` below --
    /// the typed binding needs the `NSScreen` feature.
    pub fn frame_is_on_screen(x: f64, y: f64, width: f64, height: f64) -> bool {
        use objc2::{class, msg_send, runtime::AnyObject};
        use objc2_foundation::NSRect;

        // Enough of the window on one screen to grab and move it.
        const MIN_VISIBLE: f64 = 80.0;

        unsafe {
            let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
            if screens.is_null() {
                return true;
            }
            let enumerator: *mut AnyObject = msg_send![screens, objectEnumerator];
            if enumerator.is_null() {
                return true;
            }
            loop {
                let screen: *mut AnyObject = msg_send![enumerator, nextObject];
                if screen.is_null() {
                    break;
                }
                let bounds: NSRect = msg_send![screen, frame];
                let overlap_x =
                    (x + width).min(bounds.origin.x + bounds.size.width) - x.max(bounds.origin.x);
                let overlap_y =
                    (y + height).min(bounds.origin.y + bounds.size.height) - y.max(bounds.origin.y);
                if overlap_x >= MIN_VISIBLE.min(width) && overlap_y >= MIN_VISIBLE.min(height) {
                    return true;
                }
            }
        }
        false
    }

    pub struct ScreenGeometry {
        pub id: u32,
        pub frame: (f64, f64, f64, f64),
        pub visible: (f64, f64, f64, f64),
    }

    pub fn screen_geometries() -> Vec<ScreenGeometry> {
        use objc2::{class, msg_send, runtime::AnyObject};
        use objc2_foundation::{NSRect, NSString};

        let mut geometries = Vec::new();
        unsafe {
            let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
            if screens.is_null() {
                return geometries;
            }
            let enumerator: *mut AnyObject = msg_send![screens, objectEnumerator];
            if enumerator.is_null() {
                return geometries;
            }
            let number_key = NSString::from_str("NSScreenNumber");
            loop {
                let screen: *mut AnyObject = msg_send![enumerator, nextObject];
                if screen.is_null() {
                    break;
                }
                let description: *mut AnyObject = msg_send![screen, deviceDescription];
                if description.is_null() {
                    continue;
                }
                let number: *mut AnyObject = msg_send![description, objectForKey: &*number_key];
                if number.is_null() {
                    continue;
                }
                let id: u32 = msg_send![number, unsignedIntValue];
                let frame: NSRect = msg_send![screen, frame];
                let visible: NSRect = msg_send![screen, visibleFrame];
                geometries.push(ScreenGeometry {
                    id,
                    frame: (
                        frame.origin.x,
                        frame.origin.y,
                        frame.size.width,
                        frame.size.height,
                    ),
                    visible: (
                        visible.origin.x,
                        visible.origin.y,
                        visible.size.width,
                        visible.size.height,
                    ),
                });
            }
        }
        geometries
    }

    /// `orderFrontRegardless` on the retained handle: bring a restored window
    /// forward without activating the app -- the dev loop relaunches on every
    /// rebuild and must not steal focus from whatever the user is typing in.
    /// Same task-only rule as every other ordering call here.
    pub fn order_front_native(native: &NativeWindow) {
        native.0.orderFrontRegardless();
        rerun_occlusion_handler_after_show(&native.0);
    }

    /// Lift a floating panel to the front of its level, first restoring the
    /// level if anything lowered it below `level`.
    pub fn raise_panel_native(native: &NativeWindow, level: isize) {
        if native.0.level() < level {
            native.0.setLevel(level);
        }
        native.0.orderFrontRegardless();
    }

    /// The `NSWindow` behind a gpui window.
    pub fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
        // Test builds only ever have gpui's test windows, which panic when
        // asked for a platform handle instead of returning an error.
        if cfg!(test) {
            return None;
        }
        // Fully qualified: `Window` also has an inherent `window_handle()`
        // returning gpui's own `AnyWindowHandle`.
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let view = appkit.ns_view.as_ptr() as *const NSView;
        // The view pointer is valid for the lifetime of the gpui window, and we
        // are inside a live `&Window`.
        unsafe { (*view).window() }
    }

    pub fn apply_panel_behavior(window: &Window, behavior: PanelBehavior) {
        // Every Cap window comes through here right after opening, which makes
        // it the one reliable place to repair the display link (see
        // `install_occlusion_shim`).
        kick_display_link(window);
        let Some(ns_window) = ns_window(window) else {
            tracing::error!("no NSWindow behind gpui window; panel behavior not applied");
            return;
        };
        // Before the level: `setFloatingPanel:` resets it to
        // `NSFloatingWindowLevel`.
        if behavior.join_all_spaces {
            apply_fullscreen_overlay_behavior(&ns_window);
        }
        ns_window.setLevel(behavior.level);
        tracing::debug!(
            requested = behavior.level,
            actual = ns_window.level(),
            "panel level applied"
        );
        ns_window.setHasShadow(behavior.shadow);
    }

    /// Stay visible on every Space, including another app's fullscreen.
    ///
    /// `FullScreenPrimary` is what a document window uses to *become*
    /// fullscreen. On a normal `NSWindow` it also keeps the window out of
    /// foreign fullscreen Spaces. `FullScreenAuxiliary` is the flag AppKit
    /// documents for floating over those Spaces, and it is what
    /// tauri-nspanel's fullscreen example sets after the panel swizzle.
    fn apply_fullscreen_overlay_behavior(ns_window: &NSWindow) {
        // Changing an initialized NSWindow's class breaks AppKit's KVO teardown.
        // Callers that need a panel must create it as Floating or PopUp.
        unsafe {
            ns_window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            ns_window.setHidesOnDeactivate(false);
            let can_float: bool = objc2::msg_send![
                ns_window,
                respondsToSelector: objc2::sel!(setFloatingPanel:)
            ];
            if can_float {
                let _: () = objc2::msg_send![ns_window, setFloatingPanel: true];
            }
        }
    }

    /// `NSWindow.setAlphaValue:` -- the whole of
    /// `crate::platform::set_window_opacity` in the Tauri app, which is what
    /// `set_teleprompter_window_opacity` calls with
    /// `windowOpacityPercent / 100`. The clamp is theirs too
    /// (`opacity.clamp(0.45, 1.0)`), and it is the reason the slider's floor is
    /// 45.
    ///
    /// Takes the retained handle for the [`place_overlay_panel`] reason:
    /// changing a window's alpha re-enters gpui's own window callbacks
    /// (occlusion, in particular), so it must run with no gpui borrow held.
    ///
    /// Returns the value AppKit reports back, for the probe log.
    pub fn set_window_alpha(native: &NativeWindow, alpha: f64) -> f64 {
        use objc2::msg_send;
        let alpha = alpha.clamp(0.45, 1.0);
        unsafe {
            let _: () = msg_send![&*native.0, setAlphaValue: alpha];
            native.0.alphaValue()
        }
    }

    /// `NSWindowSharingType`: `ReadOnly` (1) is the default, `None` (0) is the
    /// content-protected state.
    const NS_WINDOW_SHARING_NONE: usize = 0;
    const NS_WINDOW_SHARING_READ_ONLY: usize = 1;

    /// `window.set_content_protected(..)` -- what `apply_content_protection`
    /// does to every Cap window whose title `window_capture_excluded` matches,
    /// which for the teleprompter is unconditionally true
    /// (`if window_title == CapWindowId::Teleprompter.title() { return true }`).
    /// Tauri's implementation of `set_content_protected` on macOS is
    /// `setSharingType: None`/`ReadOnly`, so that is what this is.
    ///
    /// Returns the value AppKit reports back, for the probe log.
    /// Whether the window is already left out of screen captures.
    pub fn window_capture_hidden(native: &NativeWindow) -> bool {
        use objc2::msg_send;
        let sharing: usize = unsafe { msg_send![&*native.0, sharingType] };
        sharing == NS_WINDOW_SHARING_NONE
    }

    pub fn set_window_capture_hidden(native: &NativeWindow, hidden: bool) -> usize {
        use objc2::msg_send;
        let sharing = if hidden {
            NS_WINDOW_SHARING_NONE
        } else {
            NS_WINDOW_SHARING_READ_ONLY
        };
        unsafe {
            let _: () = msg_send![&*native.0, setSharingType: sharing];
            msg_send![&*native.0, sharingType]
        }
    }

    pub fn set_window_click_through(native: &NativeWindow, click_through: bool) -> bool {
        native.0.setIgnoresMouseEvents(click_through);
        native.0.ignoresMouseEvents() == click_through
    }

    /// No AppKit fade when the window is shown or closed: the window draws
    /// its own.
    pub fn set_window_unanimated(native: &NativeWindow) {
        native
            .0
            .setAnimationBehavior(objc2_app_kit::NSWindowAnimationBehavior::None);
    }

    thread_local! {
        static DRAW_CURSOR: std::cell::OnceCell<Option<Retained<AnyObject>>> =
            const { std::cell::OnceCell::new() };
    }

    /// A pen with its nib on the hot spot, dark ink inside a light outline so
    /// it reads over any content, at 2x for Retina.
    fn build_draw_cursor() -> Option<Retained<AnyObject>> {
        use objc2::{class, msg_send};

        const POINTS: u32 = 24;
        const SCALE: u32 = 2;
        let pen = r#"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>"#;
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke-linecap="round" stroke-linejoin="round"><g stroke="white" stroke-width="4.5">{pen}</g><g stroke="black" stroke-width="1.75" fill="white">{pen}</g></svg>"#
        );
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(POINTS * SCALE, POINTS * SCALE)?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(SCALE as f32, SCALE as f32),
            &mut pixmap.as_mut(),
        );
        let png = pixmap.encode_png().ok()?;
        unsafe {
            let data: *mut AnyObject = msg_send![
                class!(NSData),
                dataWithBytes: png.as_ptr().cast::<std::ffi::c_void>(),
                length: png.len(),
            ];
            if data.is_null() {
                return None;
            }
            let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let image: *mut AnyObject = msg_send![image, initWithData: data];
            let image = Retained::from_raw(image)?;
            let size = f64::from(POINTS);
            let _: () = msg_send![&*image, setSize: objc2_foundation::NSSize::new(size, size)];
            let cursor: *mut AnyObject = msg_send![class!(NSCursor), alloc];
            let cursor: *mut AnyObject = msg_send![
                cursor,
                initWithImage: &*image,
                hotSpot: objc2_foundation::NSPoint::new(2.5, 21.5),
            ];
            Retained::from_raw(cursor)
        }
    }

    /// The pen while drawing on screen. The drawing panel never becomes the
    /// key window, so gpui's cursor rects do not apply to it; the cursor is
    /// set directly on pointer events instead. `set` registers the image with
    /// the window server over a synchronous message each time, which profiled
    /// as most of the main thread's work while drawing, so it only runs when
    /// something else has replaced the pen.
    pub fn set_draw_cursor() {
        use objc2::{class, msg_send};
        DRAW_CURSOR.with(|cursor| {
            let Some(cursor) = cursor.get_or_init(build_draw_cursor) else {
                return;
            };
            let current: *mut AnyObject = unsafe { msg_send![class!(NSCursor), currentCursor] };
            if !std::ptr::eq(current.cast_const(), &**cursor) {
                let _: () = unsafe { msg_send![&**cursor, set] };
            }
        });
    }

    pub fn reset_cursor() {
        use objc2::{class, msg_send};
        unsafe {
            let arrow: *mut AnyObject = msg_send![class!(NSCursor), arrowCursor];
            if !arrow.is_null() {
                let _: () = msg_send![arrow, set];
            }
        }
    }

    /// `orderOut:` -- hide without closing, the way the Tauri main window
    /// hides while the recording controls bar is up. Takes the retained
    /// handle for the same reason [`place_overlay_panel`] does: ordering a
    /// window in or out synchronously re-enters gpui's window callbacks, so
    /// it must run with no gpui borrow held.
    pub fn hide_native(native: &NativeWindow) {
        native.0.orderOut(None);
    }

    /// Reverse of [`hide_native`] -- `makeKeyAndOrderFront:`, after
    /// `deminiaturize:` for a window [`miniaturize_native`] sent to the Dock.
    pub fn show_native(native: &NativeWindow) {
        use objc2::msg_send;
        unsafe {
            let miniaturized: bool = msg_send![&*native.0, isMiniaturized];
            if miniaturized {
                let _: () = msg_send![&*native.0, deminiaturize: std::ptr::null_mut::<AnyObject>()];
            }
        }
        native.0.makeKeyAndOrderFront(None);
        rerun_occlusion_handler_after_show(&native.0);
    }

    /// [`show_native`] for an ordinary window, which lives on the Space it
    /// opened on. Raised from Cap's main window, which is on every Space, a
    /// window left on another Space would stay there while the main window
    /// hides, so it moves to the active Space first. A fullscreen window
    /// keeps its own Space.
    pub fn show_native_on_active_space(native: &NativeWindow) {
        use objc2::msg_send;
        const MOVE_TO_ACTIVE_SPACE: usize = 1 << 1;
        const FULL_SCREEN: usize = 1 << 14;
        unsafe {
            let on_active_space: bool = msg_send![&*native.0, isOnActiveSpace];
            let miniaturized: bool = msg_send![&*native.0, isMiniaturized];
            let mask: usize = msg_send![&*native.0, styleMask];
            if on_active_space || miniaturized || mask & FULL_SCREEN != 0 {
                show_native(native);
                return;
            }
            let behavior: usize = msg_send![&*native.0, collectionBehavior];
            let _: () =
                msg_send![&*native.0, setCollectionBehavior: behavior | MOVE_TO_ACTIVE_SPACE];
            show_native(native);
            let _: () = msg_send![&*native.0, setCollectionBehavior: behavior];
        }
        tracing::info!("window moved from another Space to the active one");
    }

    /// [`show_native`] without making the window key: it comes to the front
    /// (out of the Dock if it was there) and the app in use keeps the keyboard.
    pub fn show_native_quietly(native: &NativeWindow) {
        use objc2::msg_send;
        unsafe {
            let miniaturized: bool = msg_send![&*native.0, isMiniaturized];
            if miniaturized {
                let _: () = msg_send![&*native.0, deminiaturize: std::ptr::null_mut::<AnyObject>()];
            }
        }
        native.0.orderFrontRegardless();
        rerun_occlusion_handler_after_show(&native.0);
    }

    const KEY_ON_CLICK: &str = "so.cap.key-on-click";
    const KEY_WHEN_ACTIVE: &str = "so.cap.key-when-active";

    type CanBecomeKey = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> objc2::runtime::Bool;

    static PANEL_CAN_BECOME_KEY: std::sync::OnceLock<CanBecomeKey> = std::sync::OnceLock::new();

    /// Let `window`, a non-activating panel, become key only from a click
    /// inside it. A key non-activating panel takes the keyboard from the app
    /// in use without Cap becoming active, and AppKit hands key status to one
    /// whenever Cap has no other key window (a window shown without focus,
    /// another Cap window hiding).
    pub fn take_key_only_on_click(window: &Window) {
        use objc2::msg_send;
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        if !install_key_on_click_shim() {
            return;
        }
        let identifier = NSString::from_str(KEY_ON_CLICK);
        unsafe {
            let _: () = msg_send![&*ns_window, setIdentifier: &*identifier];
        }
    }

    /// Let `window`, a non-activating panel, become key only while Cap is the
    /// active app or from a click inside it, so it never takes the keyboard
    /// from the app in use when another Cap window hides.
    pub fn take_key_only_when_active(window: &Window) {
        use objc2::msg_send;
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        if !install_key_on_click_shim() {
            return;
        }
        let identifier = NSString::from_str(KEY_WHEN_ACTIVE);
        unsafe {
            let _: () = msg_send![&*ns_window, setIdentifier: &*identifier];
        }
    }

    /// `canBecomeKeyWindow` for gpui's panel class: unchanged for every panel
    /// except those [`take_key_only_on_click`] or [`take_key_only_when_active`]
    /// tagged, which say yes while AppKit handles a mouse-down inside them,
    /// and the latter also while Cap is active.
    unsafe extern "C-unwind" fn panel_can_become_key(
        this: *mut AnyObject,
        selector: Sel,
    ) -> objc2::runtime::Bool {
        use objc2::{class, msg_send, runtime::Bool};
        let identifier: Option<Retained<NSString>> = unsafe { msg_send![this, identifier] };
        let identifier = identifier.map(|identifier| identifier.to_string());
        let inherited = || match PANEL_CAN_BECOME_KEY.get() {
            Some(original) => unsafe { original(this, selector) },
            None => Bool::YES,
        };
        let when_active = identifier.as_deref() == Some(KEY_WHEN_ACTIVE);
        if !when_active && identifier.as_deref() != Some(KEY_ON_CLICK) {
            return inherited();
        }
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if when_active {
                let active: bool = msg_send![app, isActive];
                if active {
                    return inherited();
                }
            }
            let event: *mut AnyObject = msg_send![app, currentEvent];
            if event.is_null() {
                return Bool::NO;
            }
            let kind: usize = msg_send![event, type];
            let target: *mut AnyObject = msg_send![event, window];
            // NSEventTypeLeftMouseDown, RightMouseDown, OtherMouseDown
            Bool::new(matches!(kind, 1 | 3 | 25) && target == this)
        }
    }

    fn install_key_on_click_shim() -> bool {
        use objc2::{ffi, runtime::AnyClass, sel};
        static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *INSTALLED.get_or_init(|| {
            let Some(class) = AnyClass::get(c"GPUIPanel") else {
                return false;
            };
            let method = unsafe { ffi::class_getInstanceMethod(class, sel!(canBecomeKeyWindow)) };
            if method.is_null() {
                return false;
            }
            let Some(current) = (unsafe { ffi::method_getImplementation(method) }) else {
                return false;
            };
            let original =
                unsafe { std::mem::transmute::<objc2::runtime::Imp, CanBecomeKey>(current) };
            if PANEL_CAN_BECOME_KEY.set(original).is_err() {
                return false;
            }
            let shim = unsafe {
                std::mem::transmute::<CanBecomeKey, objc2::runtime::Imp>(panel_can_become_key)
            };
            let _ = unsafe { ffi::method_setImplementation(method, shim) };
            tracing::info!("installed key-on-click shim on GPUIPanel");
            true
        })
    }

    /// Start an AppKit file drag of `path` from the mouse-down being handled
    /// right now (`NSApp.currentEvent`): what Finder hands System Settings,
    /// which adds a dropped `.app` to a privacy list. Called from a gpui
    /// mouse-down listener; the session runs from the event loop afterwards.
    pub fn begin_file_drag(window: &Window, path: &std::path::Path) -> bool {
        use objc2::{class, msg_send};
        use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

        let Some(ns) = ns_window(window) else {
            return false;
        };
        let source = file_drag_source();
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let event: *mut AnyObject = msg_send![app, currentEvent];
            let view: *mut AnyObject = msg_send![&*ns, contentView];
            if event.is_null() || view.is_null() || source.is_null() {
                return false;
            }
            let path = NSString::from_str(&path.to_string_lossy());
            let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*path];
            if url.is_null() {
                return false;
            }
            let item: *mut AnyObject = msg_send![class!(NSDraggingItem), alloc];
            let item: *mut AnyObject = msg_send![item, initWithPasteboardWriter: url];
            if item.is_null() {
                return false;
            }
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let icon: *mut AnyObject = msg_send![workspace, iconForFile: &*path];
            let _: () = msg_send![icon, setSize: NSSize::new(64., 64.)];
            let location: NSPoint = msg_send![event, locationInWindow];
            let point: NSPoint = msg_send![view, convertPoint: location, fromView: std::ptr::null_mut::<AnyObject>()];
            let frame = NSRect::new(
                NSPoint::new(point.x - 32., point.y - 32.),
                NSSize::new(64., 64.),
            );
            let _: () = msg_send![item, setDraggingFrame: frame, contents: icon];
            let items: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: item];
            let _: () = msg_send![item, release];
            let session: *mut AnyObject = msg_send![
                view,
                beginDraggingSessionWithItems: items,
                event: event,
                source: source
            ];
            if session.is_null() {
                return false;
            }
            let _: () = msg_send![session, setAnimatesToStartingPositionsOnCancelOrFail: true];
            true
        }
    }

    /// The `NSDraggingSource` for [`begin_file_drag`]: copy/link/generic when
    /// the drag leaves the app, nothing inside it. One instance, never freed.
    fn file_drag_source() -> *mut AnyObject {
        use std::sync::OnceLock;

        use objc2::runtime::{AnyProtocol, ClassBuilder, NSObject};
        use objc2::{ClassType, msg_send, sel};

        unsafe extern "C" fn operation_mask(
            _receiver: *mut AnyObject,
            _selector: Sel,
            _session: *mut AnyObject,
            context: isize,
        ) -> usize {
            const OUTSIDE_APPLICATION: isize = 0;
            const COPY_LINK_GENERIC: usize = 1 | 2 | 4;
            if context == OUTSIDE_APPLICATION {
                COPY_LINK_GENERIC
            } else {
                0
            }
        }

        static SOURCE: OnceLock<usize> = OnceLock::new();
        *SOURCE.get_or_init(|| {
            let Some(mut builder) = ClassBuilder::new(c"CapFileDragSource", NSObject::class())
            else {
                return 0;
            };
            unsafe {
                builder.add_method(
                    sel!(draggingSession:sourceOperationMaskForDraggingContext:),
                    operation_mask
                        as unsafe extern "C" fn(
                            *mut AnyObject,
                            Sel,
                            *mut AnyObject,
                            isize,
                        ) -> usize,
                );
            }
            if let Some(protocol) = AnyProtocol::get(c"NSDraggingSource") {
                builder.add_protocol(protocol);
            }
            let class = builder.register();
            let instance: *mut AnyObject = unsafe { msg_send![class, new] };
            instance as usize
        }) as *mut AnyObject
    }

    /// System Settings' main window in CoreGraphics coordinates (global,
    /// top-left origin) -- bounds and owner pid are readable without Screen
    /// Recording, titles are not, so the window is found by pid and size.
    pub fn system_settings_frame() -> Option<(f64, f64, f64, f64)> {
        use core_foundation::array::{CFArray, CFArrayRef};
        use core_foundation::base::{CFType, TCFType};
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::number::CFNumber;
        use core_foundation::string::{CFString, CFStringRef};
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
            static kCGWindowOwnerPID: CFStringRef;
            static kCGWindowLayer: CFStringRef;
            static kCGWindowBounds: CFStringRef;
        }
        const ON_SCREEN_ONLY: u32 = 1 << 0;
        const EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

        let pid: i32 = unsafe {
            let bundle = NSString::from_str("com.apple.systempreferences");
            let apps: *mut AnyObject = msg_send![
                class!(NSRunningApplication),
                runningApplicationsWithBundleIdentifier: &*bundle
            ];
            if apps.is_null() {
                return None;
            }
            let app: *mut AnyObject = msg_send![apps, firstObject];
            if app.is_null() {
                return None;
            }
            msg_send![app, processIdentifier]
        };

        let list = unsafe {
            let raw = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP_ELEMENTS, 0);
            if raw.is_null() {
                return None;
            }
            CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(raw)
        };
        let number = |dict: &CFDictionary<CFString, CFType>, key: &CFString| -> Option<f64> {
            dict.find(key)?.downcast::<CFNumber>()?.to_f64()
        };
        let (owner_key, layer_key, bounds_key) = unsafe {
            (
                CFString::wrap_under_get_rule(kCGWindowOwnerPID),
                CFString::wrap_under_get_rule(kCGWindowLayer),
                CFString::wrap_under_get_rule(kCGWindowBounds),
            )
        };
        let mut best: Option<(f64, f64, f64, f64)> = None;
        for window in list.iter() {
            if number(&window, &owner_key) != Some(pid as f64)
                || number(&window, &layer_key) != Some(0.)
            {
                continue;
            }
            let Some(bounds) = window
                .find(&bounds_key)
                .and_then(|value| value.downcast::<CFDictionary>())
            else {
                continue;
            };
            let bounds: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(bounds.as_concrete_TypeRef()) };
            let field = |name: &'static str| number(&bounds, &CFString::from_static_string(name));
            let (Some(x), Some(y), Some(w), Some(h)) =
                (field("X"), field("Y"), field("Width"), field("Height"))
            else {
                continue;
            };
            if w < 320. || h < 240. {
                continue;
            }
            if best.is_none_or(|(_, _, bw, bh)| w * h > bw * bh) {
                best = Some((x, y, w, h));
            }
        }
        best
    }

    /// Whether macOS is asking the user to let Cap control another app right
    /// now: from 27.3, an app set to "Ask First" for Cap under System & App
    /// Protection Override raises this prompt (owned by
    /// `universalAccessAuthWarn`) on Cap's first Accessibility call into it.
    /// Owner names are readable without Screen Recording.
    pub fn app_control_prompt_visible() -> bool {
        use core_foundation::array::{CFArray, CFArrayRef};
        use core_foundation::base::{CFType, TCFType};
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::{CFString, CFStringRef};

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
            static kCGWindowOwnerName: CFStringRef;
        }
        const ON_SCREEN_ONLY: u32 = 1 << 0;
        const EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

        let list = unsafe {
            let raw = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP_ELEMENTS, 0);
            if raw.is_null() {
                return false;
            }
            CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(raw)
        };
        let owner_key = unsafe { CFString::wrap_under_get_rule(kCGWindowOwnerName) };
        list.iter().any(|window| {
            window
                .find(&owner_key)
                .and_then(|value| value.downcast::<CFString>())
                .is_some_and(|owner| owner.to_string() == "universalAccessAuthWarn")
        })
    }

    /// The frontmost app's pid.
    pub fn frontmost_app_pid() -> Option<i32> {
        use objc2::{class, msg_send};

        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
            if app.is_null() {
                return None;
            }
            // `pid_t`, an `i32`.
            let pid: i32 = msg_send![app, processIdentifier];
            (pid > 0).then_some(pid)
        }
    }

    /// The frontmost app's pid when it is not Cap.
    pub fn frontmost_other_app_pid() -> Option<i32> {
        frontmost_app_pid().filter(|pid| *pid != std::process::id() as i32)
    }

    /// Activate the running app `pid`, as [`focus_capture_target_window`]
    /// does for a picked window's owner.
    pub fn activate_app_pid(pid: i32) -> bool {
        use objc2::{class, msg_send};

        /// `NSApplicationActivationOptions::ActivateIgnoringOtherApps`, an
        /// `NSUInteger`.
        const ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;
        unsafe {
            let running: *mut AnyObject = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            if running.is_null() {
                return false;
            }
            msg_send![running, activateWithOptions: ACTIVATE_IGNORING_OTHER_APPS]
        }
    }

    /// Whether the user is in System Settings or one of the authentication
    /// sheets a privacy-list change raises.
    pub fn system_settings_frontmost() -> bool {
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
            if app.is_null() {
                return false;
            }
            let bundle: *mut NSString = msg_send![app, bundleIdentifier];
            let Some(bundle) = bundle.as_ref() else {
                return false;
            };
            matches!(
                bundle.to_string().as_str(),
                "com.apple.systempreferences"
                    | "com.apple.SecurityAgent"
                    | "com.apple.LocalAuthentication.UIAgent"
            )
        }
    }

    fn exe_in_app_bundle() -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Some(macos_dir) = exe.parent() else {
            return false;
        };
        let Some(contents_dir) = macos_dir.parent() else {
            return false;
        };
        let Some(app_dir) = contents_dir.parent() else {
            return false;
        };
        macos_dir.file_name().is_some_and(|name| name == "MacOS")
            && contents_dir
                .file_name()
                .is_some_and(|name| name == "Contents")
            && app_dir.extension().is_some_and(|ext| ext == "app")
    }

    pub fn has_bundle_dock_icon() -> bool {
        use objc2::msg_send;
        use objc2::rc::autoreleasepool;
        use objc2_foundation::{NSBundle, NSString};
        autoreleasepool(|_| {
            let bundle = NSBundle::mainBundle();
            if bundle.bundleIdentifier().is_none() && !exe_in_app_bundle() {
                return false;
            }
            let icon_file_key = NSString::from_str("CFBundleIconFile");
            let icon_name_key = NSString::from_str("CFBundleIconName");
            unsafe {
                let icon_file: *mut AnyObject =
                    msg_send![&*bundle, objectForInfoDictionaryKey: &*icon_file_key];
                let icon_name: *mut AnyObject =
                    msg_send![&*bundle, objectForInfoDictionaryKey: &*icon_name_key];
                !icon_file.is_null() || !icon_name.is_null()
            }
        })
    }

    /// Loads the embedded dock icon for unbundled binaries; a `.app` bundle
    /// already declares `icon.icns` in `Info.plist`, and calling
    /// `setApplicationIconImage:` at runtime overrides the bundle icon.
    pub fn load_dock_icon(fallback_png: &[u8]) -> Option<DockIcon> {
        use objc2::rc::autoreleasepool;
        use objc2::{class, msg_send};
        autoreleasepool(|_| {
            if has_bundle_dock_icon() {
                return None;
            }
            unsafe {
                let data: *mut AnyObject = msg_send![
                    class!(NSData),
                    dataWithBytes: fallback_png.as_ptr().cast::<std::ffi::c_void>(),
                    length: fallback_png.len(),
                ];
                if data.is_null() {
                    return None;
                }
                let alloc: *mut AnyObject = msg_send![class!(NSImage), alloc];
                let raw: *mut AnyObject = msg_send![alloc, initWithData: data];
                Retained::from_raw(raw).map(|image| DockIcon { image })
            }
        })
    }

    pub fn set_dock_icon(icon: DockIcon) {
        use objc2::{class, msg_send};
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if !app.is_null() {
                let _: () = msg_send![app, setApplicationIconImage: &*icon.image];
            }
        }
        tracing::info!("dock icon set");
    }

    pub struct DockIcon {
        image: Retained<AnyObject>,
    }

    unsafe impl Send for DockIcon {}

    /// Close the window the way the red traffic light does: ask the
    /// delegate's `windowShouldClose:` (gpui's `on_window_should_close`,
    /// where every window's close bookkeeping lives), then `close`.
    ///
    /// NOT `performClose:`. That is the obvious spelling and it silently
    /// refuses here -- observed on macOS 26 with the close button present,
    /// enabled, and the delegate wired (the ⌘W action logged, `performClose:`
    /// returned, the window stayed). Its close-button simulation is the only
    /// part the contract loses, so the two real steps are spelled out
    /// directly. Same retained-handle discipline as [`hide_native`].
    pub fn close_native(native: &NativeWindow) {
        use objc2::{msg_send, sel};
        unsafe {
            let delegate: *mut AnyObject = msg_send![&*native.0, delegate];
            let should_close: bool = if delegate.is_null() {
                true
            } else {
                let responds: bool =
                    msg_send![delegate, respondsToSelector: sel!(windowShouldClose:)];
                if responds {
                    msg_send![delegate, windowShouldClose: &*native.0]
                } else {
                    true
                }
            };
            tracing::info!(should_close, "close_native");
            if should_close {
                let _: () = msg_send![&*native.0, close];
            }
        }
    }

    // -- The global Escape hotkey (Carbon) -------------------------------

    /// `tauri_plugin_global_shortcut`'s macOS backend is Carbon
    /// `RegisterEventHotKey`, and `target_select_overlay.rs:595-617` registers
    /// a plain `Escape` while the target-select overlays are up (and only
    /// then -- a permanently-registered global Escape would swallow the key
    /// system-wide). The overlays need it because the main window hides while
    /// the picker is up, which usually leaves the app with no key window, and
    /// the overlays themselves are non-activating panels: an ordinary key
    /// handler has nothing to be delivered to.
    ///
    /// The Carbon handler fires on the main thread inside the event
    /// dispatcher, not inside a gpui update -- but the established discipline
    /// applies anyway: it posts into a channel and a foreground task drains it
    /// with a clean borrow (the tray's shape).
    mod escape_hotkey {
        use std::cell::{Cell, RefCell};
        use std::ffi::c_void;

        type OsStatus = i32;
        #[repr(C)]
        struct EventTypeSpec {
            event_class: u32,
            event_kind: u32,
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct EventHotKeyId {
            signature: u32,
            id: u32,
        }

        /// `'keyb'` / `kEventHotKeyPressed` / `kVK_Escape` / `'CapG'`.
        const K_EVENT_CLASS_KEYBOARD: u32 = 0x6b65_7962;
        const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
        const KVK_ESCAPE: u32 = 53;
        const KVK_RETURN: u32 = 36;
        const ESCAPE_ID: u32 = 1;
        const RETURN_ID: u32 = 2;
        const SIGNATURE: u32 = 0x4361_7047;
        /// `kEventParamDirectObject` (`'----'`) / `typeEventHotKeyID` (`'hkid'`) /
        /// `eventNotHandledErr`.
        const K_EVENT_PARAM_DIRECT_OBJECT: u32 = 0x2d2d_2d2d;
        const TYPE_EVENT_HOT_KEY_ID: u32 = 0x686b_6964;
        const EVENT_NOT_HANDLED_ERR: OsStatus = -9874;

        #[link(name = "Carbon", kind = "framework")]
        unsafe extern "C" {
            fn GetEventDispatcherTarget() -> *mut c_void;
            fn GetEventParameter(
                event: *mut c_void,
                name: u32,
                desired_type: u32,
                actual_type: *mut u32,
                buffer_size: usize,
                actual_size: *mut usize,
                data: *mut c_void,
            ) -> OsStatus;
            fn InstallEventHandler(
                target: *mut c_void,
                handler: extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> OsStatus,
                num_types: usize,
                types: *const EventTypeSpec,
                user_data: *mut c_void,
                out_ref: *mut *mut c_void,
            ) -> OsStatus;
            fn RegisterEventHotKey(
                key_code: u32,
                modifiers: u32,
                id: EventHotKeyId,
                target: *mut c_void,
                options: u32,
                out_ref: *mut *mut c_void,
            ) -> OsStatus;
            fn UnregisterEventHotKey(hotkey: *mut c_void) -> OsStatus;
        }

        thread_local! {
            static ESCAPE_TX: RefCell<Option<flume::Sender<()>>> = const { RefCell::new(None) };
            static RETURN_TX: RefCell<Option<flume::Sender<()>>> = const { RefCell::new(None) };
            static HOTKEY: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
            static RETURN_HOTKEY: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
            static HANDLER_INSTALLED: Cell<bool> = const { Cell::new(false) };
        }

        extern "C" fn escape_pressed(
            _call_ref: *mut c_void,
            event: *mut c_void,
            _user_data: *mut c_void,
        ) -> OsStatus {
            // The dispatcher target sees every hot key in the process before
            // its own target does, including global-hotkey's app shortcuts on
            // the application target. Claiming those swallowed every shortcut
            // once the first picker had installed this handler, so anything
            // that is not this Escape goes on to its own handler.
            let mut pressed = EventHotKeyId {
                signature: 0,
                id: 0,
            };
            let status = unsafe {
                GetEventParameter(
                    event,
                    K_EVENT_PARAM_DIRECT_OBJECT,
                    TYPE_EVENT_HOT_KEY_ID,
                    std::ptr::null_mut(),
                    std::mem::size_of::<EventHotKeyId>(),
                    std::ptr::null_mut(),
                    (&raw mut pressed).cast(),
                )
            };
            if status != 0 || pressed.signature != SIGNATURE {
                return EVENT_NOT_HANDLED_ERR;
            }
            let channel = if pressed.id == RETURN_ID {
                &RETURN_TX
            } else {
                &ESCAPE_TX
            };
            channel.with(|tx| {
                if let Some(sender) = tx.borrow().as_ref() {
                    let _ = sender.send(());
                }
            });
            0
        }

        /// Return presses while [`register_return`] holds the key. Each call
        /// replaces the previous stream.
        pub fn return_events() -> flume::Receiver<()> {
            let (tx, rx) = flume::unbounded();
            RETURN_TX.with(|slot| *slot.borrow_mut() = Some(tx));
            rx
        }

        /// Register the global Return, for as long as a capture runs. It
        /// takes Return from every app, so it is never held longer.
        pub fn register_return() {
            if !RETURN_HOTKEY.with(|slot| slot.get().is_null()) || !install_handler() {
                return;
            }
            let id = EventHotKeyId {
                signature: SIGNATURE,
                id: RETURN_ID,
            };
            let mut hotkey = std::ptr::null_mut();
            let status = unsafe {
                RegisterEventHotKey(
                    KVK_RETURN,
                    0,
                    id,
                    GetEventDispatcherTarget(),
                    0,
                    &mut hotkey,
                )
            };
            if status != 0 {
                tracing::warn!(status, "RegisterEventHotKey(Return) failed");
                return;
            }
            RETURN_HOTKEY.with(|slot| slot.set(hotkey));
            tracing::info!("global Return hotkey registered");
        }

        pub fn unregister_return() {
            let hotkey = RETURN_HOTKEY.with(|slot| slot.replace(std::ptr::null_mut()));
            if hotkey.is_null() {
                return;
            }
            unsafe {
                let _ = UnregisterEventHotKey(hotkey);
            }
            tracing::info!("global Return hotkey unregistered");
        }

        fn install_handler() -> bool {
            if HANDLER_INSTALLED.with(Cell::get) {
                return true;
            }
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut handler_ref = std::ptr::null_mut();
            let status = unsafe {
                InstallEventHandler(
                    GetEventDispatcherTarget(),
                    escape_pressed,
                    1,
                    &spec,
                    std::ptr::null_mut(),
                    &mut handler_ref,
                )
            };
            if status != 0 {
                tracing::warn!(status, "InstallEventHandler failed; no global keys");
                return false;
            }
            HANDLER_INSTALLED.with(|slot| slot.set(true));
            true
        }

        /// The press stream. First call wires the channel; the handler itself
        /// is installed lazily by [`register`] so an app that never opens a
        /// picker never touches Carbon.
        pub fn events() -> flume::Receiver<()> {
            let (tx, rx) = flume::unbounded();
            ESCAPE_TX.with(|slot| *slot.borrow_mut() = Some(tx));
            rx
        }

        /// Register the global Escape. Idempotent; main thread only (every
        /// caller is a window-orchestration function, which run there).
        pub fn register() {
            if !HOTKEY.with(|slot| slot.get().is_null()) {
                return;
            }
            if !install_handler() {
                return;
            }
            unsafe {
                let id = EventHotKeyId {
                    signature: SIGNATURE,
                    id: ESCAPE_ID,
                };
                let mut hotkey = std::ptr::null_mut();
                let status = RegisterEventHotKey(
                    KVK_ESCAPE,
                    0,
                    id,
                    GetEventDispatcherTarget(),
                    0,
                    &mut hotkey,
                );
                if status != 0 {
                    tracing::warn!(status, "RegisterEventHotKey(Escape) failed");
                    return;
                }
                HOTKEY.with(|slot| slot.set(hotkey));
                tracing::info!("global Escape hotkey registered");
            }
        }

        /// Unregister. Idempotent; Escape goes back to the system.
        pub fn unregister() {
            let hotkey = HOTKEY.with(|slot| slot.replace(std::ptr::null_mut()));
            if hotkey.is_null() {
                return;
            }
            unsafe {
                let _ = UnregisterEventHotKey(hotkey);
            }
            tracing::info!("global Escape hotkey unregistered");
        }
    }

    pub fn escape_hotkey_events() -> flume::Receiver<()> {
        escape_hotkey::events()
    }
    pub fn register_escape_hotkey() {
        escape_hotkey::register();
    }
    pub fn unregister_escape_hotkey() {
        escape_hotkey::unregister();
    }
    pub fn return_hotkey_events() -> flume::Receiver<()> {
        escape_hotkey::return_events()
    }
    pub fn register_return_hotkey() {
        escape_hotkey::register_return();
    }
    pub fn unregister_return_hotkey() {
        escape_hotkey::unregister_return();
    }

    /// `performMiniaturize:` -- the selector muda gives the Window menu's
    /// Minimize item. Same retained-handle discipline as [`hide_native`]:
    /// miniaturizing re-enters gpui's own window callbacks.
    pub fn minimize_native(native: &NativeWindow) {
        use objc2::msg_send;
        unsafe {
            let _: () =
                msg_send![&*native.0, performMiniaturize: std::ptr::null_mut::<AnyObject>()];
        }
    }

    /// `miniaturize:` for the main window, which gpui creates without
    /// `NSMiniaturizableWindowMask` (`titlebar: None`) and AppKit then refuses
    /// to minimise. The bit is set only around the call, past the
    /// [`lock_borderless_style`] guard, so the window keeps its buttonless
    /// style. Same retained-handle discipline as [`hide_native`].
    pub fn miniaturize_native(native: &NativeWindow) {
        use objc2::msg_send;
        const MINIATURIZABLE: usize = 1 << 2;
        unsafe {
            let mask: usize = msg_send![&*native.0, styleMask];
            set_style_mask_unguarded(native, mask | MINIATURIZABLE);
            let _: () = msg_send![&*native.0, miniaturize: std::ptr::null_mut::<AnyObject>()];
            set_style_mask_unguarded(native, mask);
        }
    }

    /// `setStyleMask:` through the inherited implementation when
    /// [`lock_borderless_style`] has replaced it, so the guard cannot rewrite
    /// the mask.
    fn set_style_mask_unguarded(native: &NativeWindow, mask: usize) {
        use objc2::{msg_send, runtime::AnyClass};
        let own_class: *const AnyClass = unsafe { msg_send![&*native.0, class] };
        match SET_STYLE_MASK_SUPER.get() {
            Some(&(class, imp)) if class == own_class as usize && imp != 0 => {
                let imp: unsafe extern "C-unwind" fn(*mut AnyObject, Sel, usize) =
                    unsafe { std::mem::transmute(imp) };
                let this: *mut AnyObject = (&*native.0 as *const NSWindow).cast_mut().cast();
                unsafe { imp(this, objc2::sel!(setStyleMask:), mask) };
            }
            _ => unsafe {
                let _: () = msg_send![&*native.0, setStyleMask: mask];
            },
        }
    }

    /// `isMiniaturized`. A plain getter, so it is safe inside a gpui update.
    pub fn window_is_minimized(window: &Window) -> bool {
        use objc2::msg_send;
        ns_window(window).is_some_and(|ns| unsafe { msg_send![&*ns, isMiniaturized] })
    }

    /// `performZoom:` -- muda's Window > Zoom.
    pub fn zoom_native(native: &NativeWindow) {
        use objc2::msg_send;
        unsafe {
            let _: () = msg_send![&*native.0, performZoom: std::ptr::null_mut::<AnyObject>()];
        }
    }

    /// `toggleFullScreen:` -- muda's View > (Enter|Exit) Full Screen.
    pub fn toggle_fullscreen_native(native: &NativeWindow) {
        use objc2::msg_send;
        unsafe {
            let _: () = msg_send![&*native.0, toggleFullScreen: std::ptr::null_mut::<AnyObject>()];
        }
    }

    /// `window.is_visible()` -- what `sync_macos_dock_visibility` asks every
    /// window. A plain getter, so it is safe inside a gpui update.
    pub fn window_is_visible(window: &Window) -> bool {
        ns_window(window).is_some_and(|ns| ns.isVisible())
    }

    /// Whether the window has a close button (`NSWindowStyleMaskClosable`):
    /// the windows ⌘W may close. gpui only sets it with a titlebar, so the
    /// main window, camera bubble, controls bar and target overlays never
    /// have it. A plain getter, so it is safe inside a gpui update.
    pub fn window_is_closable(window: &Window) -> bool {
        use objc2::msg_send;
        const CLOSABLE: usize = 1 << 1;
        ns_window(window).is_some_and(|ns| {
            let mask: usize = unsafe { msg_send![&*ns, styleMask] };
            mask & CLOSABLE != 0
        })
    }

    /// Show without stealing key status -- `orderFrontRegardless`, what the
    /// Tauri app calls on the recording controls panel.
    pub fn show_window_without_focus(window: &Window) {
        if let Some(ns_window) = ns_window(window) {
            ns_window.orderFrontRegardless();
            rerun_occlusion_handler_after_show(&ns_window);
        }
    }

    /// The CGWindowID, which is also what `scap_targets::WindowId` wraps on
    /// macOS -- used to exclude our own controls bar from the capture.
    pub fn window_number(window: &Window) -> Option<isize> {
        ns_window(window).map(|w| w.windowNumber())
    }

    // -- The open panel ------------------------------------------------------

    /// `<input type="file" accept="image/...">`, which on macOS is an
    /// `NSOpenPanel` (`ConfigSidebar.tsx:2508-2542`).
    ///
    /// `runModal` spins AppKit's own modal run loop, so like every other call
    /// here it must be made with no gpui borrow held -- from a spawned task,
    /// never from inside an update.
    pub fn open_audio_panel() -> Option<std::path::PathBuf> {
        open_file_panel(&["mp3", "wav", "m4a", "ogg", "flac", "aac"])
    }

    pub fn open_image_panel(extensions: &[&str]) -> Option<std::path::PathBuf> {
        open_file_panel(extensions)
    }

    pub fn save_file_panel(suggested: &str, extensions: &[&str]) -> Option<std::path::PathBuf> {
        match try_save_file_panel(suggested, extensions) {
            Ok(path) => path,
            Err(error) => {
                tracing::error!(error, "Save dialog failed");
                None
            }
        }
    }

    pub fn try_save_file_panel(
        suggested: &str,
        extensions: &[&str],
    ) -> Result<Option<std::path::PathBuf>, String> {
        use objc2::{class, msg_send};
        use objc2_foundation::{NSArray, NSString};

        unsafe {
            let panel: *mut AnyObject = msg_send![class!(NSSavePanel), savePanel];
            if panel.is_null() {
                return Err("The save dialog is unavailable".to_string());
            }
            let _: () = msg_send![panel, setCanCreateDirectories: true];
            let _: () = msg_send![panel, setNameFieldStringValue: &*NSString::from_str(suggested)];
            if !extensions.is_empty() {
                let types: Vec<Retained<NSString>> = extensions
                    .iter()
                    .map(|extension| NSString::from_str(extension))
                    .collect();
                let types = NSArray::from_retained_slice(&types);
                let _: () = msg_send![panel, setAllowedFileTypes: &*types];
            }
            let response: isize = msg_send![panel, runModal];
            if response == 0 {
                return Ok(None);
            }
            if response != 1 {
                return Err("The save dialog could not be displayed".to_string());
            }
            let url: *mut AnyObject = msg_send![panel, URL];
            if url.is_null() {
                return Err("The save dialog did not return a file path".to_string());
            }
            let path: *mut NSString = msg_send![url, path];
            if path.is_null() {
                return Err("The save dialog did not return a file path".to_string());
            }
            Ok(Some(std::path::PathBuf::from((*path).to_string())))
        }
    }

    pub fn copy_file_to_clipboard(path: &std::path::Path, _cx: &gpui::App) -> Result<(), String> {
        use objc2::rc::autoreleasepool;
        use objc2::runtime::Bool;
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        let path = super::clipboard_file_path(path)?;
        let path = path
            .to_str()
            .ok_or("The clipboard file path is not valid Unicode")?;
        autoreleasepool(|_| unsafe {
            let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pasteboard.is_null() {
                return Err(crate::i18n::tr::dialog::clipboard::unavailable().into());
            }
            let url_class = class!(NSURL);
            let ns_path = NSString::from_str(path);
            let url: *mut AnyObject = msg_send![url_class, fileURLWithPath: &*ns_path];
            if url.is_null() {
                return Err("Failed to build file URL".into());
            }
            let objects: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: url];
            let _: isize = msg_send![pasteboard, clearContents];
            let ok: Bool = msg_send![pasteboard, writeObjects: objects];
            if ok.as_bool() {
                Ok(())
            } else {
                Err(crate::i18n::tr::dialog::clipboard::copy_file_failed().into())
            }
        })
    }

    pub struct ClipboardImage(Vec<u8>);

    pub fn prepare_clipboard_image(bytes: Vec<u8>) -> Result<ClipboardImage, String> {
        Ok(ClipboardImage(bytes))
    }

    pub fn write_clipboard_image(image: ClipboardImage, _cx: &gpui::App) -> Result<(), String> {
        use objc2::rc::autoreleasepool;
        use objc2::runtime::Bool;
        use objc2::{class, msg_send};
        use objc2_foundation::NSData;

        autoreleasepool(|_| unsafe {
            let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pasteboard.is_null() {
                return Err(crate::i18n::tr::dialog::clipboard::unavailable().into());
            }
            let data = NSData::with_bytes(&image.0);
            let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let image: *mut AnyObject = msg_send![image, initWithData: &*data];
            let image = Retained::from_raw(image).ok_or("Failed to load image")?;
            let objects: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*image];
            let _: isize = msg_send![pasteboard, clearContents];
            let ok: Bool = msg_send![pasteboard, writeObjects: objects];
            if ok.as_bool() {
                Ok(())
            } else {
                Err(crate::i18n::tr::dialog::clipboard::copy_image_failed().into())
            }
        })
    }

    fn open_file_panel(extensions: &[&str]) -> Option<std::path::PathBuf> {
        use objc2::{class, msg_send};
        use objc2_foundation::{NSArray, NSString};

        unsafe {
            let panel: *mut AnyObject = msg_send![class!(NSOpenPanel), openPanel];
            if panel.is_null() {
                return None;
            }
            let _: () = msg_send![panel, setCanChooseFiles: true];
            let _: () = msg_send![panel, setCanChooseDirectories: false];
            let _: () = msg_send![panel, setAllowsMultipleSelection: false];

            let types: Vec<Retained<NSString>> = extensions
                .iter()
                .map(|extension| NSString::from_str(extension))
                .collect();
            let types = NSArray::from_retained_slice(&types);
            let _: () = msg_send![panel, setAllowedFileTypes: &*types];

            // `NSModalResponseOK`.
            let response: isize = msg_send![panel, runModal];
            if response != 1 {
                return None;
            }
            let url: *mut AnyObject = msg_send![panel, URL];
            if url.is_null() {
                return None;
            }
            let path: *mut NSString = msg_send![url, path];
            if path.is_null() {
                return None;
            }
            Some(std::path::PathBuf::from((*path).to_string()))
        }
    }

    // -- Confirmation alerts -------------------------------------------------

    /// `@tauri-apps/plugin-dialog`'s `ask()` / `confirm()`, which on macOS are
    /// an `NSAlert` with two buttons: `messageText` is the dialog's title
    /// (defaulting to the app name for `ask`), `informativeText` the question,
    /// and the return is "was the *first* button pressed" --
    /// `NSAlertFirstButtonReturn`.
    ///
    /// `runModal` spins AppKit's own modal run loop, which re-enters gpui's
    /// window callbacks for as long as the alert is up. It must therefore be
    /// called with no gpui borrow held -- from a spawned task, never inside an
    /// update ([`place_overlay_panel`]'s rule). gpui's foreground executor is
    /// the main thread, which is where AppKit requires this to run, so a
    /// `cx.spawn` task is both the correct thread and the correct borrow state.
    pub fn confirm_dialog(
        title: &str,
        message: &str,
        accept: &str,
        cancel: &str,
        warning: bool,
    ) -> bool {
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        /// `NSAlertStyle`: `Warning = 0`, `Informational = 1`. `NSUInteger`,
        /// not `NSInteger` -- objc2's message-send verification rejects the
        /// signed spelling at runtime ("expected argument at index 0 to have
        /// type code 'Q', but found 'q'"), which is a panic, not a warning.
        const NS_ALERT_STYLE_WARNING: usize = 0;
        const NS_ALERT_STYLE_INFORMATIONAL: usize = 1;
        /// `NSAlertFirstButtonReturn`. This one *is* an `NSInteger`.
        const NS_ALERT_FIRST_BUTTON_RETURN: isize = 1000;

        unsafe {
            let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
            let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(title)];
            let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str(message)];
            let _: () = msg_send![
                &*alert,
                setAlertStyle: if warning {
                    NS_ALERT_STYLE_WARNING
                } else {
                    NS_ALERT_STYLE_INFORMATIONAL
                }
            ];
            // Order matters: the first button added is the default one, and
            // the one `NSAlertFirstButtonReturn` reports.
            let _: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(accept)];
            let _: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(cancel)];
            let response: isize = msg_send![&*alert, runModal];
            response == NS_ALERT_FIRST_BUTTON_RETURN
        }
    }

    /// [`confirm_dialog`] with only a title, over everything at the capture
    /// overlay level: an alert's own modal level sits beneath those panels.
    /// Cap comes forward so the alert takes the keyboard. Same borrow rule:
    /// call it from a spawned task.
    pub fn ask_above_panels(title: &str, accept: &str, cancel: &str) -> bool {
        confirm_above_panels(title, None, accept, cancel)
    }

    /// [`ask_above_panels`] with a message under the title. Esc picks
    /// `cancel` whatever it is called (AppKit only maps it to "Cancel").
    pub fn confirm_above_panels(
        title: &str,
        message: Option<&str>,
        accept: &str,
        cancel: &str,
    ) -> bool {
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        const NS_ALERT_STYLE_INFORMATIONAL: usize = 1;
        const NS_ALERT_FIRST_BUTTON_RETURN: isize = 1000;

        activate_app();
        unsafe {
            let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
            let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(title)];
            if let Some(message) = message {
                let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str(message)];
            }
            let _: () = msg_send![&*alert, setAlertStyle: NS_ALERT_STYLE_INFORMATIONAL];
            let _: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(accept)];
            let cancel_button: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(cancel)];
            if !cancel_button.is_null() {
                let _: () =
                    msg_send![cancel_button, setKeyEquivalent: &*NSString::from_str("\u{1b}")];
            }
            let _: () = msg_send![&*alert, layout];
            let window: *mut AnyObject = msg_send![&*alert, window];
            if !window.is_null() {
                let _: () = msg_send![window, setLevel: target_overlay_level() + 1];
            }
            let response: isize = msg_send![&*alert, runModal];
            response == NS_ALERT_FIRST_BUTTON_RETURN
        }
    }

    pub fn alert_dialog(title: &str, message: &str) {
        show_alert(title, Some(message), "OK", None);
    }

    pub fn alert_above_pins(title: &str, button: &str) {
        activate_app();
        show_alert(title, None, button, Some(under_picker_level() + 1));
    }

    fn show_alert(title: &str, message: Option<&str>, button: &str, level: Option<isize>) {
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        const NS_ALERT_STYLE_INFORMATIONAL: usize = 1;

        unsafe {
            let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
            let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(title)];
            if let Some(message) = message {
                let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str(message)];
            }
            let _: () = msg_send![&*alert, setAlertStyle: NS_ALERT_STYLE_INFORMATIONAL];
            let _: *mut AnyObject =
                msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(button)];
            let timer = level.map(|level| {
                use objc2_foundation::{NSRunLoop, NSTimer};
                use std::ptr::NonNull;

                // AppKit resets the window level as runModal begins.
                let alert = alert.clone();
                let block = block2::RcBlock::new(move |_timer: NonNull<NSTimer>| {
                    let window: *mut AnyObject = msg_send![&*alert, window];
                    let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                    let modal: *mut AnyObject = msg_send![app, modalWindow];
                    if !window.is_null() && window == modal {
                        let _: () = msg_send![window, setLevel: level];
                    }
                });
                let timer = NSTimer::timerWithTimeInterval_repeats_block(0., false, &block);
                let mode = NSString::from_str("NSModalPanelRunLoopMode");
                NSRunLoop::currentRunLoop().addTimer_forMode(&timer, &mode);
                timer
            });
            let _: isize = msg_send![&*alert, runModal];
            if let Some(timer) = timer {
                timer.invalidate();
            }
        }
    }

    pub fn activate_app() {
        use objc2::{class, msg_send};

        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if !app.is_null() {
                let _: () = msg_send![&*app, activateIgnoringOtherApps: true];
            }
        }
    }

    /// `commands.focusWindow(id)` -- the macOS body of the `focus_window`
    /// command (`src-tauri/src/target_select_overlay.rs:377-399`): the picked
    /// window's owning pid, its `NSRunningApplication`, and
    /// `activateWithOptions:ActivateIgnoringOtherApps`. Activating the *app*
    /// is all the Tauri command does on this platform -- no un-minimize, no
    /// per-window raise (that half is the `cfg(windows)` arm, which this app
    /// has no counterpart for yet).
    ///
    /// Spelled with `msg_send!` rather than `objc2_app_kit::NSRunningApplication`
    /// on purpose: the typed binding needs the `NSRunningApplication` feature
    /// on `objc2-app-kit`, and that crate version is shared with
    /// `accesskit_macos` -> `gpui_macos` -> `gpui`, so widening its feature set
    /// rebuilds the whole gpui stack for one selector.
    ///
    /// Called from a background task, never inside a gpui update: the Tauri
    /// command runs on an async command thread, and cross-process activation
    /// must not happen with the App RefCell held.
    pub fn focus_capture_target_window(id: &scap_targets::WindowId) -> bool {
        use objc2::{class, msg_send};

        /// `NSApplicationActivationOptions::ActivateIgnoringOtherApps`. An
        /// `NSUInteger`, so `usize` -- a signedness mismatch here aborts the
        /// process rather than unwinding.
        const ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;

        let Some(window) = scap_targets::Window::from_id(id) else {
            tracing::warn!(%id, "focus target window: window not found");
            return false;
        };
        // `pid_t` -- `i32`, which is what `owner_pid` hands back.
        let Some(pid) = window.raw_handle().owner_pid() else {
            tracing::warn!(%id, "focus target window: no owner pid");
            return false;
        };

        unsafe {
            let running: *mut AnyObject = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            if running.is_null() {
                tracing::warn!(%id, pid, "focus target window: no running application");
                return false;
            }
            let activated: bool =
                msg_send![running, activateWithOptions: ACTIVATE_IGNORING_OTHER_APPS];
            tracing::info!(%id, pid, activated, "focused the picked capture target");
            activated
        }
    }

    pub fn install_url_scheme_handler() {
        install_get_url_handler();
    }

    fn install_get_url_handler() {
        type OsType = u32;
        type OsErr = i16;

        #[repr(C)]
        struct AeDesc {
            descriptor_type: OsType,
            data_handle: *mut std::ffi::c_void,
        }

        #[link(name = "CoreServices", kind = "framework")]
        unsafe extern "C" {
            fn AEInstallEventHandler(
                the_ae_event_class: OsType,
                the_ae_event_id: OsType,
                handler: unsafe extern "C" fn(*const AeDesc, *mut AeDesc, isize) -> OsErr,
                handler_refcon: isize,
                is_sys_handler: u8,
            ) -> OsErr;

            fn AEGetParamPtr(
                the_apple_event: *const AeDesc,
                the_ae_keyword: OsType,
                desired_type: OsType,
                actual_type: *mut OsType,
                data_ptr: *mut std::ffi::c_void,
                maximum_size: isize,
                actual_size: *mut isize,
            ) -> OsErr;
        }

        const INTERNET_EVENT_CLASS: OsType = u32::from_be_bytes(*b"GURL");
        const GET_URL: OsType = u32::from_be_bytes(*b"GURL");
        const KEY_DIRECT_OBJECT: OsType = u32::from_be_bytes(*b"----");
        const TYPE_UTF8_TEXT: OsType = u32::from_be_bytes(*b"utf8");

        unsafe extern "C" fn handle_get_url(
            event: *const AeDesc,
            _reply: *mut AeDesc,
            _refcon: isize,
        ) -> OsErr {
            let mut actual_type = 0u32;
            let mut actual_size = 0isize;
            // Heap, and 64 KiB rather than the old 4 KiB stack array: an
            // `action` deep link carries a URL-encoded JSON payload (window
            // titles, screen names -- see `crate::deeplink`), and the Tauri
            // deep-link plugin it mirrors imposes no length cap. Anything
            // longer still is truncated to a URL that fails to parse and is
            // dropped, never mis-executed.
            let mut buffer = vec![0u8; 64 * 1024];
            let status = unsafe {
                AEGetParamPtr(
                    event,
                    KEY_DIRECT_OBJECT,
                    TYPE_UTF8_TEXT,
                    &mut actual_type,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as isize,
                    &mut actual_size,
                )
            };
            if status == 0 && actual_size > 0 {
                let len = (actual_size as usize).min(buffer.len());
                if let Ok(url) = std::str::from_utf8(&buffer[..len]) {
                    // Auth callbacks and `action` URLs both come through this
                    // one AppleEvent; `deeplink` forwards to the sign-in flow
                    // and parses actions itself.
                    crate::deeplink::submit_deep_link(url.trim_end_matches('\0'));
                }
            }
            0
        }

        unsafe {
            let _ = AEInstallEventHandler(INTERNET_EVENT_CLASS, GET_URL, handle_get_url, 0, 0);
        }
    }

    /// `current_desktop_background_source_path` (`src-tauri/recording.rs:271-305`):
    /// the file behind the main screen's desktop picture.
    pub fn desktop_picture_path() -> Option<std::path::PathBuf> {
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        unsafe {
            // Raw messages rather than `objc2_app_kit::NSScreen`: the typed
            // binding needs the `NSScreen` feature, and the rule here is that
            // objc2-app-kit's version stays pinned to gpui's so no second
            // objc2 universe gets built.
            let screen: *mut AnyObject = msg_send![class!(NSScreen), mainScreen];
            if screen.is_null() {
                return None;
            }
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return None;
            }
            let url: *mut AnyObject = msg_send![workspace, desktopImageURLForScreen: screen];
            if url.is_null() {
                return None;
            }
            let path: *mut NSString = msg_send![url, path];
            if path.is_null() {
                return None;
            }
            let path = (*path).to_string();
            (!path.is_empty()).then(|| std::path::PathBuf::from(path))
        }
    }

    // -- Activation policy (the dock icon) -----------------------------------

    /// `NSApplicationActivationPolicyRegular`: dock icon, menu bar, the lot.
    const NS_ACTIVATION_POLICY_REGULAR: isize = 0;
    /// `NSApplicationActivationPolicyAccessory`: no dock icon, and **no menu
    /// bar** -- which is why [`crate::menus`] re-activates the app after
    /// putting the policy back.
    const NS_ACTIVATION_POLICY_ACCESSORY: isize = 1;

    static DOCK_ACTIVATION_TIMING: std::sync::LazyLock<
        std::sync::Mutex<super::DockActivationTiming>,
    > = std::sync::LazyLock::new(|| {
        std::sync::Mutex::new(super::DockActivationTiming::new(std::time::Instant::now()))
    });

    pub fn dock_hide_delay() -> std::time::Duration {
        DOCK_ACTIVATION_TIMING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hide_delay(std::time::Instant::now())
    }

    /// `macos_sync_activation_policy` (`src-tauri/src/permissions.rs:173-183`):
    /// `Regular` when the dock icon should show, `Accessory` when it should
    /// not. Tauri's `set_dock_visibility` is the same `setActivationPolicy:`
    /// underneath, so the pair of calls over there is this one call here.
    ///
    /// `setActivationPolicy:` takes an `NSInteger`, so the argument must be
    /// `isize` -- objc2's message-send verification *aborts* the process on the
    /// unsigned spelling ("expected argument at index 0 to have type code 'q',
    /// but found 'Q'"), the same trap [`confirm_dialog`] documents in the other
    /// direction.
    pub fn set_activation_policy(regular: bool) -> bool {
        use objc2::{class, msg_send};
        if !regular && !dock_hide_delay().is_zero() {
            return false;
        }
        let policy = if regular {
            NS_ACTIVATION_POLICY_REGULAR
        } else {
            NS_ACTIVATION_POLICY_ACCESSORY
        };
        let applied = unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if app.is_null() {
                return false;
            }
            msg_send![app, setActivationPolicy: policy]
        };
        if applied && regular {
            DOCK_ACTIVATION_TIMING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_show(std::time::Instant::now());
        }
        applied
    }

    pub fn app_is_active() -> bool {
        use objc2::{class, msg_send};
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            !app.is_null() && msg_send![app, isActive]
        }
    }

    /// The policy AppKit currently reports, for the dock-policy probe.
    pub fn activation_policy() -> isize {
        use objc2::{class, msg_send};
        std::sync::LazyLock::force(&DOCK_ACTIVATION_TIMING);
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if app.is_null() {
                return -1;
            }
            msg_send![app, activationPolicy]
        }
    }

    /// `NSApp.windowsMenu` and `NSApp.helpMenu`, looked up by the titles the
    /// menu bar was just built with. `None` clears the Help menu.
    pub fn register_system_menus(window_title: &str, help_title: Option<&str>) {
        use objc2::{class, msg_send};
        use objc2_foundation::NSString;

        unsafe fn submenu(bar: *mut AnyObject, title: &str) -> *mut AnyObject {
            unsafe {
                let item: *mut AnyObject =
                    msg_send![bar, itemWithTitle: &*NSString::from_str(title)];
                if item.is_null() {
                    return std::ptr::null_mut();
                }
                msg_send![item, submenu]
            }
        }

        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if app.is_null() {
                return;
            }
            let bar: *mut AnyObject = msg_send![app, mainMenu];
            if bar.is_null() {
                return;
            }
            let windows = submenu(bar, window_title);
            if !windows.is_null() {
                let _: () = msg_send![app, setWindowsMenu: windows];
            }
            let help = help_title.map_or(std::ptr::null_mut(), |title| submenu(bar, title));
            let _: () = msg_send![app, setHelpMenu: help];
        }
    }

    /// One-line diagnostic of everything AppKit weighs into occlusion
    /// visibility -- how the macOS 26 display-link failure was diagnosed; keep
    /// it for the next platform mystery.
    #[allow(dead_code)]
    pub fn window_diagnostics(window: &Window) -> Option<String> {
        let w = ns_window(window)?;
        Some(format!(
            "occlusion_raw={:#x} visible={} on_active_space={} alpha={} level={} number={}",
            w.occlusionState().bits(),
            w.isVisible(),
            w.isOnActiveSpace(),
            w.alphaValue(),
            w.level(),
            w.windowNumber(),
        ))
    }

    pub fn set_nsmenu_item_prefers_visible_image(item: &NSMenuItem) {
        if objc2::available!(macos = 27.0) {
            // NSMenuItemImageVisibility: automatic = 0, visible = 1, hidden = 2
            let _: () = unsafe { objc2::msg_send![item, setPreferredImageVisibility: 1isize] };
        }
    }

    fn set_nsmenu_system_symbol(item: &NSMenuItem, symbol: &str) {
        let image = objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &objc2_foundation::NSString::from_str(symbol),
            None,
        );
        item.setImage(image.as_deref());
    }
}

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::*;

#[cfg(target_os = "linux")]
mod x11_key_grab;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod stub {
    use gpui::Window;

    use super::{ForcedAppearance, MaterialKind, PanelBehavior};

    pub fn apply_window_theme(_window: &Window, _appearance: ForcedAppearance) {}
    pub fn window_is_dark(_window: &Window) -> Option<bool> {
        None
    }

    pub fn install_window_material(_native: &NativeWindow, _radius: f64) -> Option<MaterialKind> {
        None
    }
    pub fn recording_controls_level() -> isize {
        0
    }
    pub fn target_overlay_level() -> isize {
        0
    }
    pub fn screenshot_picker_level() -> isize {
        0
    }
    pub fn recording_area_level() -> isize {
        0
    }
    pub fn under_picker_level() -> isize {
        0
    }
    pub fn set_panel_level(_native: &NativeWindow, _level: isize) {}
    pub fn teleprompter_level() -> isize {
        0
    }
    pub struct NativeWindow;
    pub fn set_window_alpha(_native: &NativeWindow, _alpha: f64) -> f64 {
        1.
    }
    pub fn window_capture_hidden(_native: &NativeWindow) -> bool {
        false
    }
    pub fn set_window_capture_hidden(_native: &NativeWindow, _hidden: bool) -> usize {
        0
    }
    pub fn set_window_click_through(_native: &NativeWindow, _click_through: bool) -> bool {
        false
    }

    pub fn set_window_unanimated(_native: &NativeWindow) {}
    pub fn set_draw_cursor() {}
    pub fn reset_cursor() {}
    pub fn native_window(_window: &Window) -> Option<NativeWindow> {
        None
    }
    pub fn debug_titlebar_state(_window: &Window) -> Option<String> {
        None
    }
    pub fn restore_borderless_style(_native: &NativeWindow) {}
    pub fn remove_popup_window_chrome(_native: &NativeWindow) {}
    pub fn place_overlay_panel(
        _native: &NativeWindow,
        _x: f64,
        _y: f64,
        _width: f64,
        _height: f64,
        _level: isize,
    ) {
    }
    pub fn set_panel_clear(_native: &NativeWindow, _clear: bool) {}
    pub fn kick_display_link(_window: &Window) {}
    pub fn take_key_only_on_click(_window: &Window) {}
    pub fn take_key_only_when_active(_window: &Window) {}
    pub fn apply_panel_behavior(window: &Window, behavior: PanelBehavior) {
        let _ = (behavior.level, behavior.join_all_spaces, behavior.shadow);
        apply_always_on_top(window);
    }

    fn apply_always_on_top(window: &Window) {
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
            };
            if let Ok(handle) = HasWindowHandle::window_handle(window)
                && let RawWindowHandle::Win32(win) = handle.as_raw()
            {
                let hwnd = win.hwnd.get() as windows_sys::Win32::Foundation::HWND;
                unsafe {
                    SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                }
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        set_x11_always_on_top(window, true);
        #[cfg(not(any(windows, unix)))]
        let _ = window;
    }

    /// Asks the X11 window manager to keep `window` above other windows, or
    /// to stop. Does nothing on Wayland, which has no such request.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn set_x11_always_on_top(window: &Window, on_top: bool) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            CLIENT_MESSAGE_EVENT, ClientMessageEvent, ConnectionExt, EventMask,
        };

        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let window_id = match handle.as_raw() {
            RawWindowHandle::Xlib(xlib) => xlib.window as u32,
            RawWindowHandle::Xcb(xcb) => xcb.window.get(),
            _ => return,
        };
        let Ok((conn, screen_num)) = x11rb::connect(None) else {
            return;
        };
        let screen = &conn.setup().roots[screen_num];
        let Ok(state) = conn.intern_atom(false, b"_NET_WM_STATE") else {
            return;
        };
        let Ok(above) = conn.intern_atom(false, b"_NET_WM_STATE_ABOVE") else {
            return;
        };
        let (Ok(state), Ok(above)) = (state.reply(), above.reply()) else {
            return;
        };
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: window_id,
            type_: state.atom,
            data: [u32::from(on_top), above.atom, 0, 0, 0].into(),
        };
        let _ = conn.send_event(
            false,
            screen.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
        let _ = conn.flush();
    }
    pub fn hide_native(_native: &NativeWindow) {}
    #[cfg(target_os = "linux")]
    pub fn begin_file_drag(window: &Window, path: &std::path::Path) -> bool {
        crate::wayland_drag::begin(window, path, Some((path, None)), |_| {})
    }
    #[cfg(not(target_os = "linux"))]
    pub fn begin_file_drag(_window: &Window, _path: &std::path::Path) -> bool {
        false
    }
    pub fn system_settings_frame() -> Option<(f64, f64, f64, f64)> {
        None
    }
    pub fn system_settings_frontmost() -> bool {
        false
    }
    pub fn app_control_prompt_visible() -> bool {
        false
    }
    pub fn show_native(_native: &NativeWindow) {}
    pub fn show_native_on_active_space(_native: &NativeWindow) {}
    pub fn show_native_quietly(_native: &NativeWindow) {}

    #[cfg(target_os = "linux")]
    pub fn remove_x11_window_decorations(window: &Window) -> anyhow::Result<()> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, PropMode};
        use x11rb::wrapper::ConnectionExt as _;

        let window_id = match HasWindowHandle::window_handle(window)?.as_raw() {
            RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => return Ok(()),
        };
        let (connection, _) = x11rb::connect(None)?;
        let atom = connection
            .intern_atom(false, b"_MOTIF_WM_HINTS")?
            .reply()?
            .atom;
        connection
            .change_property32(PropMode::REPLACE, window_id, atom, atom, &[2, 0, 0, 0, 0])?
            .check()?;
        connection.flush()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn linux_window_has_alpha(window: &Window) -> bool {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::protocol::xproto::ConnectionExt as _;

        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return false;
        };
        match handle.as_raw() {
            RawWindowHandle::Wayland(_) => true,
            RawWindowHandle::Xcb(_) | RawWindowHandle::Xlib(_) => {
                let Ok((connection, screen_num)) = x11rb::connect(None) else {
                    return false;
                };
                let atom = format!("_NET_WM_CM_S{screen_num}");
                let Ok(cookie) = connection.intern_atom(false, atom.as_bytes()) else {
                    return false;
                };
                let Ok(reply) = cookie.reply() else {
                    return false;
                };
                let Ok(owner_cookie) = connection.get_selection_owner(reply.atom) else {
                    return false;
                };
                let Ok(owner_reply) = owner_cookie.reply() else {
                    return false;
                };
                super::x11_compositor_owner_is_active(owner_reply.owner)
            }
            _ => false,
        }
    }

    /// The X11 window behind a gpui window; `None` on Wayland.
    #[cfg(target_os = "linux")]
    pub fn x11_window_id(window: &Window) -> Option<u32> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
            RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
            _ => None,
        }
    }

    /// Let the pointer through an X11 window (an empty input shape), or give
    /// it back its whole input area. False where the window is not an X11
    /// one or the X server refused. What the window draws is unchanged.
    #[cfg(target_os = "linux")]
    pub fn set_x11_click_through(window: &Window, click_through: bool) -> bool {
        let Some(window_id) = x11_window_id(window) else {
            return false;
        };
        x11_input_shape(window_id, click_through)
            .inspect_err(|error| tracing::debug!(%error, "x11 input shape not set"))
            .is_ok()
    }

    /// Cut `hole` (x, y, width, height in the window's points) out of an X11
    /// window: what lies under the hole is on screen there, for the eye and
    /// for a screen grab alike, compositor or not. False on Wayland or when
    /// the X server refused.
    #[cfg(target_os = "linux")]
    pub fn set_x11_shape_hole(window: &Window, hole: (f64, f64, f64, f64)) -> bool {
        let Some(window_id) = x11_window_id(window) else {
            return false;
        };
        let scale = f64::from(window.scale_factor());
        let size = window.viewport_size();
        let size = (
            (f64::from(f32::from(size.width)) * scale).round() as i32,
            (f64::from(f32::from(size.height)) * scale).round() as i32,
        );
        let hole = (
            (hole.0 * scale).round() as i32,
            (hole.1 * scale).round() as i32,
            (hole.2 * scale).round() as i32,
            (hole.3 * scale).round() as i32,
        );
        x11_bounding_shape(window_id, Some(&rects_around(size, hole)))
            .inspect_err(|error| tracing::debug!(%error, "x11 shape hole not set"))
            .is_ok()
    }

    /// The parts of a `size` window outside `hole`, as rectangles: the band
    /// above, the band below, and the two sides between them.
    #[cfg(target_os = "linux")]
    pub(crate) fn rects_around(
        size: (i32, i32),
        hole: (i32, i32, i32, i32),
    ) -> Vec<x11rb::protocol::xproto::Rectangle> {
        let (width, height) = size;
        let left = hole.0.clamp(0, width);
        let top = hole.1.clamp(0, height);
        let right = (hole.0 + hole.2).clamp(left, width);
        let bottom = (hole.1 + hole.3).clamp(top, height);
        let rect = |x: i32, y: i32, w: i32, h: i32| x11rb::protocol::xproto::Rectangle {
            x: x as i16,
            y: y as i16,
            width: w as u16,
            height: h as u16,
        };
        [
            rect(0, 0, width, top),
            rect(0, bottom, width, height - bottom),
            rect(0, top, left, bottom - top),
            rect(right, top, width - right, bottom - top),
        ]
        .into_iter()
        .filter(|rect| rect.width > 0 && rect.height > 0)
        .collect()
    }

    /// Shape an X11 window to a disc (centre and radius in the window's
    /// points), or to nothing: the rest of the window is not on screen, for
    /// the eye and for a screen grab alike, compositor or not. Returns once
    /// the X server has applied it. False on Wayland or when it refused.
    #[cfg(target_os = "linux")]
    pub fn set_x11_disc_shape(window: &Window, disc: Option<((f32, f32), f32)>) -> bool {
        let Some(window_id) = x11_window_id(window) else {
            return false;
        };
        let scale = window.scale_factor();
        let rects = disc.map_or_else(Vec::new, |(center, radius)| {
            disc_rows(
                (
                    (center.0 * scale).round() as i32,
                    (center.1 * scale).round() as i32,
                ),
                (radius * scale).ceil() as i32,
            )
        });
        x11_bounding_shape(window_id, Some(&rects))
            .inspect_err(|error| tracing::debug!(%error, "x11 disc shape not set"))
            .is_ok()
    }

    /// A disc of `radius` pixels about `center`, one rectangle a pixel row.
    #[cfg(target_os = "linux")]
    pub(crate) fn disc_rows(
        center: (i32, i32),
        radius: i32,
    ) -> Vec<x11rb::protocol::xproto::Rectangle> {
        let r = f64::from(radius);
        (-radius..radius)
            .filter_map(|row| {
                let middle = f64::from(row) + 0.5;
                let half = (r * r - middle * middle).max(0.).sqrt();
                let left = (f64::from(center.0) - half).round() as i32;
                let right = (f64::from(center.0) + half).round() as i32;
                (right > left).then(|| x11rb::protocol::xproto::Rectangle {
                    x: left as i16,
                    y: (center.1 + row) as i16,
                    width: (right - left) as u16,
                    height: 1,
                })
            })
            .collect()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn x11_bounding_shape(
        window_id: u32,
        rects: Option<&[x11rb::protocol::xproto::Rectangle]>,
    ) -> anyhow::Result<()> {
        use x11rb::connection::Connection;
        use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
        use x11rb::protocol::xproto::ClipOrdering;

        let (connection, _) = x11rb::connect(None)?;
        if let Some(rects) = rects {
            connection
                .shape_rectangles(
                    SO::SET,
                    SK::BOUNDING,
                    ClipOrdering::UNSORTED,
                    window_id,
                    0,
                    0,
                    rects,
                )?
                .check()?;
        } else {
            connection
                .shape_mask(SO::SET, SK::BOUNDING, window_id, 0, 0, x11rb::NONE)?
                .check()?;
        }
        connection.flush()?;
        Ok(())
    }

    /// Move and resize an X11 window to `frame` (x, y, width, height in
    /// gpui's global points). For windows the window manager leaves alone
    /// (override-redirect), which gpui places only as they open.
    #[cfg(target_os = "linux")]
    pub fn set_x11_window_frame(window: &Window, frame: (f32, f32, f32, f32)) -> bool {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt as _};
        let Some(window_id) = x11_window_id(window) else {
            return false;
        };
        let scale = window.scale_factor();
        let px = |value: f32| (value * scale).round() as i32;
        let configure = || -> anyhow::Result<()> {
            let (connection, _) = x11rb::connect(None)?;
            connection
                .configure_window(
                    window_id,
                    &ConfigureWindowAux::new()
                        .x(px(frame.0))
                        .y(px(frame.1))
                        .width(px(frame.2).max(1) as u32)
                        .height(px(frame.3).max(1) as u32),
                )?
                .check()?;
            connection.flush()?;
            Ok(())
        };
        configure()
            .inspect_err(|error| tracing::debug!(%error, "x11 window frame not set"))
            .is_ok()
    }

    /// Whether an X11 window is mapped and viewable; false on Wayland.
    #[cfg(target_os = "linux")]
    pub fn x11_window_viewable(window: &Window) -> bool {
        use x11rb::protocol::xproto::{ConnectionExt as _, MapState};
        let Some(window_id) = x11_window_id(window) else {
            return false;
        };
        x11rb::connect(None)
            .ok()
            .and_then(|(connection, _)| {
                connection
                    .get_window_attributes(window_id)
                    .ok()?
                    .reply()
                    .ok()
            })
            .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE)
    }

    #[cfg(target_os = "linux")]
    fn x11_input_shape(window_id: u32, click_through: bool) -> anyhow::Result<()> {
        use x11rb::connection::Connection;
        use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
        use x11rb::protocol::xproto::ClipOrdering;

        let (connection, _) = x11rb::connect(None)?;
        if click_through {
            connection
                .shape_rectangles(
                    SO::SET,
                    SK::INPUT,
                    ClipOrdering::UNSORTED,
                    window_id,
                    0,
                    0,
                    &[],
                )?
                .check()?;
        } else {
            // No mask: the input shape is the window's whole area again.
            connection
                .shape_mask(SO::SET, SK::INPUT, window_id, 0, 0, x11rb::NONE)?
                .check()?;
        }
        connection.flush()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn set_x11_window_visible(window: &Window, visible: bool) -> anyhow::Result<()> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;

        let window_id = match HasWindowHandle::window_handle(window)?.as_raw() {
            RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => return Ok(()),
        };
        let (connection, _) = x11rb::connect(None)?;
        if visible {
            connection.map_window(window_id)?.check()?;
        } else {
            connection.unmap_window(window_id)?.check()?;
        }
        connection.flush()?;
        Ok(())
    }

    pub fn window_frame(_native: &NativeWindow) -> (f64, f64, f64, f64) {
        (0., 0., 0., 0.)
    }
    pub fn set_window_frame(_native: &NativeWindow, _x: f64, _y: f64, _width: f64, _height: f64) {}
    pub fn window_visible_frame(_native: &NativeWindow) -> Option<(f64, f64, f64, f64)> {
        None
    }
    pub fn order_front_native(_native: &NativeWindow) {}
    pub fn raise_panel_native(_native: &NativeWindow, _level: isize) {}
    pub fn frame_is_on_screen(_x: f64, _y: f64, _width: f64, _height: f64) -> bool {
        true
    }

    pub fn close_native(_native: &NativeWindow) {}
    #[cfg(not(target_os = "linux"))]
    pub fn show_about_panel(_name: &str, _version: &str) {}
    /// A dialog with the version and the lines of the macOS About panel. On
    /// its own thread: the dialog blocks until it is closed, and the main
    /// window keeps drawing meanwhile. A second About while one is open does
    /// nothing.
    #[cfg(target_os = "linux")]
    pub fn show_about_panel(_name: &str, version: &str) {
        use std::sync::atomic::{AtomicBool, Ordering};

        static OPEN: AtomicBool = AtomicBool::new(false);
        if OPEN.swap(true, Ordering::AcqRel) {
            return;
        }
        let title = crate::i18n::tr::menu::app::about().to_string();
        let message = crate::linux_app_menu::about_message(version);
        let spawned = std::thread::Builder::new()
            .name("cap-about".into())
            .spawn(move || {
                alert_dialog(&title, &message);
                OPEN.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            OPEN.store(false, Ordering::Release);
            tracing::warn!(%error, "could not open About Cap");
        }
    }
    // The pickers' global Escape and Return: on X11 a grab held while the
    // focus is outside Cap (`x11_key_grab`); nothing on Wayland.
    #[cfg(target_os = "linux")]
    pub fn escape_hotkey_events() -> flume::Receiver<()> {
        super::x11_key_grab::events(super::x11_key_grab::Key::Escape)
    }
    #[cfg(not(target_os = "linux"))]
    pub fn escape_hotkey_events() -> flume::Receiver<()> {
        // A channel whose sender is dropped immediately: the drain task's
        // `recv` errors once and the task exits.
        flume::unbounded().1
    }
    pub fn register_escape_hotkey() {
        #[cfg(target_os = "linux")]
        super::x11_key_grab::set_wanted(super::x11_key_grab::Key::Escape, true);
    }
    pub fn unregister_escape_hotkey() {
        #[cfg(target_os = "linux")]
        super::x11_key_grab::set_wanted(super::x11_key_grab::Key::Escape, false);
    }
    #[cfg(target_os = "linux")]
    pub fn return_hotkey_events() -> flume::Receiver<()> {
        super::x11_key_grab::events(super::x11_key_grab::Key::Return)
    }
    #[cfg(not(target_os = "linux"))]
    pub fn return_hotkey_events() -> flume::Receiver<()> {
        flume::unbounded().1
    }
    pub fn register_return_hotkey() {
        #[cfg(target_os = "linux")]
        super::x11_key_grab::set_wanted(super::x11_key_grab::Key::Return, true);
    }
    pub fn unregister_return_hotkey() {
        #[cfg(target_os = "linux")]
        super::x11_key_grab::set_wanted(super::x11_key_grab::Key::Return, false);
    }
    pub fn minimize_native(_native: &NativeWindow) {}
    pub fn window_is_minimized(_window: &Window) -> bool {
        false
    }
    pub fn zoom_native(_native: &NativeWindow) {}
    pub fn toggle_fullscreen_native(_native: &NativeWindow) {}
    pub fn window_is_visible(_window: &Window) -> bool {
        false
    }
    pub fn window_is_closable(_window: &Window) -> bool {
        false
    }
    pub fn show_window_without_focus(_window: &Window) {}
    pub fn window_number(_window: &Window) -> Option<isize> {
        None
    }
    pub fn open_image_panel(_extensions: &[&str]) -> Option<std::path::PathBuf> {
        None
    }
    pub fn confirm_dialog(
        title: &str,
        message: &str,
        accept: &str,
        cancel: &str,
        warning: bool,
    ) -> bool {
        if !crate::linux_dialog::zenity_available()
            && let Some(accepted) = crate::linux_dialog::show(&crate::linux_dialog::Request {
                title: title.to_string(),
                message: message.to_string(),
                accept: accept.to_string(),
                cancel: Some(cancel.to_string()),
                cancel_filled: false,
            })
        {
            return accepted;
        }
        let level = if warning {
            rfd::MessageLevel::Warning
        } else {
            rfd::MessageLevel::Info
        };
        let result = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(message)
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                accept.to_string(),
                cancel.to_string(),
            ))
            .set_level(level)
            .show();
        super::confirmation_accepted(result, accept)
    }

    pub fn alert_dialog(title: &str, message: &str) {
        if !crate::linux_dialog::zenity_available()
            && crate::linux_dialog::show(&crate::linux_dialog::Request {
                title: title.to_string(),
                message: message.to_string(),
                accept: "OK".to_string(),
                cancel: None,
                cancel_filled: false,
            })
            .is_some()
        {
            return;
        }
        let _ = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(message)
            .set_buttons(rfd::MessageButtons::Ok)
            .set_level(rfd::MessageLevel::Info)
            .show();
    }

    pub fn activate_app() {}

    /// No-op off macOS: the Tauri command's other arm is `SetForegroundWindow`
    /// (+ a conditional `SW_RESTORE`) on an `HWND`, and this app has no Windows
    /// window layer yet.
    pub fn focus_capture_target_window(_id: &scap_targets::WindowId) -> bool {
        false
    }

    pub fn install_url_scheme_handler() {}

    pub fn copy_file_to_clipboard(path: &std::path::Path, cx: &gpui::App) -> Result<(), String> {
        let path = super::clipboard_file_path(path)?;
        let item: gpui::ClipboardItem =
            gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(vec![path].into())).into();
        #[cfg(target_os = "linux")]
        let written = crate::wayland_clipboard::write(item, cx);
        #[cfg(not(target_os = "linux"))]
        let written = cx.try_write_to_clipboard(item);
        written.map_err(crate::i18n::tr::dialog::clipboard::copy_file)
    }

    pub struct ClipboardImage(gpui::ClipboardItem);

    pub fn prepare_clipboard_image(bytes: Vec<u8>) -> Result<ClipboardImage, String> {
        let format = match image::guess_format(&bytes).map_err(|error| error.to_string())? {
            image::ImageFormat::Png => gpui::ImageFormat::Png,
            image::ImageFormat::Jpeg => gpui::ImageFormat::Jpeg,
            image::ImageFormat::WebP => gpui::ImageFormat::Webp,
            image::ImageFormat::Gif => gpui::ImageFormat::Gif,
            image::ImageFormat::Bmp => gpui::ImageFormat::Bmp,
            image::ImageFormat::Tiff => gpui::ImageFormat::Tiff,
            _ => return Err("Unsupported clipboard image format".into()),
        };
        let image = gpui::Image::from_bytes(format, bytes);
        Ok(ClipboardImage(gpui::ClipboardItem {
            entries: vec![gpui::ClipboardEntry::Image(image)],
        }))
    }

    pub fn write_clipboard_image(image: ClipboardImage, cx: &gpui::App) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        let written = crate::wayland_clipboard::write(image.0, cx);
        #[cfg(not(target_os = "linux"))]
        let written = cx.try_write_to_clipboard(image.0);
        written.map_err(crate::i18n::tr::dialog::clipboard::copy_image)
    }
    pub fn desktop_picture_path() -> Option<std::path::PathBuf> {
        #[cfg(target_os = "linux")]
        {
            crate::linux_wallpaper::current()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
    pub fn set_activation_policy(_regular: bool) -> bool {
        false
    }
    pub fn activation_policy() -> isize {
        -1
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub use stub::*;

/// The level a picker overlay takes: shielding for a screenshot picker once
/// Screen Recording is granted, the recording pickers' level otherwise.
pub fn picker_level_for(
    screenshot: bool,
    screen_granted: bool,
    shielding: isize,
    picker: isize,
) -> isize {
    if screenshot && screen_granted {
        shielding
    } else {
        picker
    }
}

#[cfg(target_os = "linux")]
const X11_NO_OWNER: u32 = x11rb::NONE;

#[cfg(all(not(target_os = "linux"), test))]
const X11_NO_OWNER: u32 = 0;

#[cfg(any(target_os = "linux", test))]
fn x11_compositor_owner_is_active(owner: u32) -> bool {
    owner != X11_NO_OWNER
}

#[cfg(test)]
mod tests {
    #[test]
    fn x11_compositor_owner_is_active_when_non_zero() {
        assert!(!super::x11_compositor_owner_is_active(0));
        assert!(super::x11_compositor_owner_is_active(1));
        assert!(super::x11_compositor_owner_is_active(0x0040_0001));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn screenshot_pickers_shield_the_screen_once_screen_recording_is_granted() {
        let (shielding, picker) = (2_147_483_628, 26);
        assert_eq!(
            super::picker_level_for(true, true, shielding, picker),
            shielding
        );
        // Until it is granted the system's prompt must be able to show.
        assert_eq!(
            super::picker_level_for(true, false, shielding, picker),
            picker
        );
        // Recording pickers keep their level.
        assert_eq!(
            super::picker_level_for(false, true, shielding, picker),
            picker
        );
        assert_eq!(
            super::picker_level_for(false, false, shielding, picker),
            picker
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn clear_forced_font_smoothing_runs_once_and_preserves_user_overrides() {
        use core_foundation::base::{CFType, CFTypeRef, TCFType};
        use core_foundation::number::CFNumber;
        use core_foundation::string::{CFString, CFStringRef};

        unsafe extern "C" {
            static kCFPreferencesCurrentUser: CFStringRef;
            static kCFPreferencesAnyHost: CFStringRef;
            fn CFPreferencesCopyValue(
                key: CFStringRef,
                application: CFStringRef,
                user: CFStringRef,
                host: CFStringRef,
            ) -> CFTypeRef;
            fn CFPreferencesSetAppValue(
                key: CFStringRef,
                value: CFTypeRef,
                application: CFStringRef,
            );
            fn CFPreferencesAppSynchronize(application: CFStringRef) -> u8;
        }

        let domain = format!("so.cap.desktop.test.font-smoothing.{}", std::process::id());
        let app = CFString::new(&domain);
        let key = CFString::new("AppleFontSmoothing");
        let marker_key = CFString::new(super::mac::CLEARED_FONT_SMOOTHING_MARKER_KEY);

        struct Cleanup {
            app: CFString,
            key: CFString,
            marker_key: CFString,
            domain: String,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    CFPreferencesSetAppValue(
                        self.key.as_concrete_TypeRef(),
                        std::ptr::null(),
                        self.app.as_concrete_TypeRef(),
                    );
                    CFPreferencesSetAppValue(
                        self.marker_key.as_concrete_TypeRef(),
                        std::ptr::null(),
                        self.app.as_concrete_TypeRef(),
                    );
                    CFPreferencesAppSynchronize(self.app.as_concrete_TypeRef());
                }
                if let Some(home) = std::env::var_os("HOME") {
                    let plist = std::path::PathBuf::from(home)
                        .join("Library/Preferences")
                        .join(format!("{}.plist", self.domain));
                    let _ = std::fs::remove_file(plist);
                }
            }
        }
        let _cleanup = Cleanup {
            app: app.clone(),
            key: key.clone(),
            marker_key: marker_key.clone(),
            domain,
        };

        let read_value = || -> Option<i64> {
            let ptr = unsafe {
                CFPreferencesCopyValue(
                    key.as_concrete_TypeRef(),
                    app.as_concrete_TypeRef(),
                    kCFPreferencesCurrentUser,
                    kCFPreferencesAnyHost,
                )
            };
            if ptr.is_null() {
                return None;
            }
            let value = unsafe { CFType::wrap_under_create_rule(ptr) };
            value.downcast::<CFNumber>().and_then(|n| n.to_i64())
        };

        let write_value = |val: i32| {
            let num = CFNumber::from(val);
            unsafe {
                CFPreferencesSetAppValue(
                    key.as_concrete_TypeRef(),
                    num.as_CFTypeRef(),
                    app.as_concrete_TypeRef(),
                );
                CFPreferencesAppSynchronize(app.as_concrete_TypeRef());
            }
        };

        write_value(2);
        unsafe {
            super::mac::clear_forced_font_smoothing_for_app(app.as_concrete_TypeRef());
        }
        assert_eq!(read_value(), Some(2));

        unsafe {
            CFPreferencesSetAppValue(
                marker_key.as_concrete_TypeRef(),
                std::ptr::null(),
                app.as_concrete_TypeRef(),
            );
            CFPreferencesAppSynchronize(app.as_concrete_TypeRef());
        }

        write_value(0);
        assert_eq!(read_value(), Some(0));
        unsafe {
            super::mac::clear_forced_font_smoothing_for_app(app.as_concrete_TypeRef());
        }
        assert_eq!(read_value(), None);

        write_value(0);
        unsafe {
            super::mac::clear_forced_font_smoothing_for_app(app.as_concrete_TypeRef());
        }
        assert_eq!(read_value(), Some(0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn target_picker_sits_above_the_menu_bar_and_recording_stacking_is_unchanged() {
        const MAIN_MENU_LEVEL: isize = 24;
        const STATUS_LEVEL: isize = 25;
        const FULL_SCREEN_APP_LEVEL: isize = 999;
        let picker = super::target_overlay_level();
        assert!(picker > STATUS_LEVEL && picker > MAIN_MENU_LEVEL);
        assert!(picker > FULL_SCREEN_APP_LEVEL);
        assert_eq!(super::recording_controls_level(), 8);
        assert_eq!(super::recording_area_level(), 7);
    }

    #[test]
    fn dock_hide_waits_for_the_latest_show_without_extending_on_read() {
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let mut timing = super::DockActivationTiming::new(start);
        assert_eq!(
            timing.hide_delay(start + Duration::from_millis(100)),
            Duration::from_millis(900)
        );
        assert_eq!(
            timing.hide_delay(start + Duration::from_secs(1)),
            Duration::ZERO
        );
        timing.record_show(start + Duration::from_secs(2));
        assert_eq!(
            timing.hide_delay(start + Duration::from_millis(2500)),
            Duration::from_millis(500)
        );
        assert_eq!(
            timing.hide_delay(start + Duration::from_secs(3)),
            Duration::ZERO
        );
    }

    #[test]
    fn native_quit_permission_is_consumed_by_exactly_one_callback() {
        let (requests, receiver) = super::NativeQuitRequests::new();
        requests.permit_exit();
        assert!(requests.request());
        assert!(receiver.try_recv().is_err());
        assert!(!requests.request());
        assert_eq!(receiver.try_recv(), Ok(()));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn concurrent_native_quit_requests_are_cancelled_and_coalesced() {
        let (requests, receiver) = super::NativeQuitRequests::new();
        let requests = std::sync::Arc::new(requests);
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let requests = requests.clone();
                std::thread::spawn(move || requests.request())
            })
            .collect();
        for thread in threads {
            assert!(!thread.join().unwrap());
        }
        assert_eq!(receiver.try_recv(), Ok(()));
        assert!(receiver.try_recv().is_err());
        assert!(!requests.request());
        assert_eq!(receiver.try_recv(), Ok(()));
    }

    #[test]
    fn concurrent_native_callbacks_cannot_reuse_an_exit_permit() {
        let (requests, receiver) = super::NativeQuitRequests::new();
        requests.permit_exit();
        let requests = std::sync::Arc::new(requests);
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let requests = requests.clone();
                std::thread::spawn(move || requests.request())
            })
            .collect();
        let permitted = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .filter(|permitted| *permitted)
            .count();
        assert_eq!(permitted, 1);
        assert_eq!(receiver.try_recv(), Ok(()));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn missing_native_quit_consumer_never_authorizes_termination() {
        let (requests, receiver) = super::NativeQuitRequests::new();
        drop(receiver);
        assert!(!requests.request());
    }

    #[test]
    fn newest_clipboard_request_wins() {
        let writes = super::ClipboardWrites::new();
        let a = writes.request();
        let b = writes.request();
        assert!(!writes.is_current(a));
        assert!(writes.is_current(b));
    }

    #[test]
    fn completed_clipboard_write_does_not_invalidate_a_later_request() {
        let writes = super::ClipboardWrites::new();
        let a = writes.request();
        assert!(writes.is_current(a));
        let b = writes.request();
        assert!(writes.is_current(b));
        assert!(!writes.is_current(a));
    }

    #[test]
    fn concurrent_clipboard_requests_get_distinct_ids_and_only_the_newest_is_current() {
        let writes = std::sync::Arc::new(super::ClipboardWrites::new());
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let writes = writes.clone();
                std::thread::spawn(move || writes.request())
            })
            .collect();
        let mut ids: Vec<u64> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids, (1..=8).collect::<Vec<_>>());
        let current: Vec<_> = ids.iter().filter(|id| writes.is_current(**id)).collect();
        assert_eq!(current, [&8]);
    }

    #[test]
    fn clipboard_request_ids_increase_from_one() {
        let writes = super::ClipboardWrites::new();
        let ids: Vec<_> = (0..4).map(|_| writes.request()).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
    }

    #[test]
    fn confirmation_accepts_native_ok_and_matching_custom_label_only() {
        let accept = "Install update";

        assert!(super::confirmation_accepted(
            rfd::MessageDialogResult::Ok,
            accept
        ));
        assert!(super::confirmation_accepted(
            rfd::MessageDialogResult::Custom(accept.to_string()),
            accept
        ));
        assert!(!super::confirmation_accepted(
            rfd::MessageDialogResult::Custom("Ignore".to_string()),
            accept
        ));
        assert!(!super::confirmation_accepted(
            rfd::MessageDialogResult::Cancel,
            accept
        ));
        assert!(!super::confirmation_accepted(
            rfd::MessageDialogResult::No,
            accept
        ));
        assert!(!super::confirmation_accepted(
            rfd::MessageDialogResult::Yes,
            accept
        ));
    }
}

#[cfg(test)]
mod file_dialog_tests {
    use super::*;
    use std::{
        future::Future,
        sync::atomic::AtomicU8,
        task::{Context, Poll, Waker},
    };

    #[test]
    fn unowned_dialog_failures_read_without_raw_portal_errors() {
        let raw = "org.freedesktop.portal.Error.Failed: zbus";
        for error in [
            LinuxFileDialogError::BeforeDispatch(raw.into()),
            LinuxFileDialogError::NativeResponse(raw.into()),
        ] {
            let message = unowned_dialog_message(&error);
            assert_eq!(message, "File dialog unavailable");
        }
        for error in [
            LinuxFileDialogError::Busy,
            LinuxFileDialogError::Indeterminate(raw.into()),
            LinuxFileDialogError::RestartRequired,
        ] {
            let message = unowned_dialog_message(&error);
            assert_eq!(message, error.message());
            assert!(!message.contains(raw));
        }
    }

    #[test]
    fn active_native_dialog_rejects_repeated_requests() {
        let active = AtomicU8::new(0);
        let mut permit = FileDialogPermit::acquire(&active).unwrap();
        assert!(matches!(
            FileDialogPermit::acquire(&active),
            Err(LinuxFileDialogError::Busy)
        ));
        permit.allow_reuse();
        drop(permit);
        assert!(FileDialogPermit::acquire(&active).is_ok());
    }

    fn complete(result: LinuxFileDialogResult) -> (AtomicU8, LinuxFileDialogResult) {
        let active = AtomicU8::new(0);
        let permit = FileDialogPermit::acquire(&active).unwrap();
        let (sender, receiver) = flume::bounded(1);
        {
            let mut future = Box::pin(complete_file_dialog(permit, async { result }, sender));
            let mut cx = Context::from_waker(Waker::noop());
            assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(()));
        }
        (active, receiver.recv().unwrap())
    }

    #[test]
    fn cancel_releases_admission_before_delivering_result() {
        let (active, result) = complete(Ok(None));
        assert_eq!(result, Ok(None));
        assert!(FileDialogPermit::acquire(&active).is_ok());
    }

    #[test]
    fn accept_releases_admission_before_delivering_path() {
        let path = std::path::PathBuf::from("accepted.mp4");
        let (active, result) = complete(Ok(Some(path.clone())));
        assert_eq!(result, Ok(Some(path)));
        assert!(FileDialogPermit::acquire(&active).is_ok());
    }

    #[test]
    fn before_dispatch_failure_allows_retry() {
        let error = LinuxFileDialogError::BeforeDispatch("invalid folder".into());
        let (active, result) = complete(Err(error.clone()));
        assert_eq!(result, Err(error));
        assert!(FileDialogPermit::acquire(&active).is_ok());
    }

    #[test]
    fn terminal_native_error_allows_retry() {
        let error = LinuxFileDialogError::NativeResponse("rejected by portal".into());
        let (active, result) = complete(Err(error.clone()));
        assert_eq!(result, Err(error));
        assert!(FileDialogPermit::acquire(&active).is_ok());
    }

    #[test]
    fn ambiguous_dispatch_failure_requires_restart() {
        let error = LinuxFileDialogError::Indeterminate("response stream lost".into());
        let (active, result) = complete(Err(error.clone()));
        assert_eq!(result, Err(error));
        assert!(matches!(
            FileDialogPermit::acquire(&active),
            Err(LinuxFileDialogError::RestartRequired)
        ));
        assert!(
            LinuxFileDialogError::RestartRequired
                .message()
                .contains("restart Cap")
        );
    }

    #[test]
    fn caller_drop_retains_admission_until_native_response() {
        let active = AtomicU8::new(0);
        let permit = FileDialogPermit::acquire(&active).unwrap();
        let (native_sender, native_receiver) = flume::bounded(1);
        let (sender, receiver) = flume::bounded(1);
        let mut future = Box::pin(complete_file_dialog(
            permit,
            async move { native_receiver.recv_async().await.unwrap() },
            sender,
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        drop(receiver);
        assert!(matches!(
            FileDialogPermit::acquire(&active),
            Err(LinuxFileDialogError::Busy)
        ));
        native_sender.send(Ok(None)).unwrap();
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(()));
        assert!(FileDialogPermit::acquire(&active).is_ok());
    }

    #[test]
    fn unexpected_worker_drop_does_not_reopen_admission() {
        let active = AtomicU8::new(0);
        let permit = FileDialogPermit::acquire(&active).unwrap();
        let (sender, _receiver) = flume::bounded(1);
        let mut future = Box::pin(complete_file_dialog(permit, std::future::pending(), sender));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        drop(future);
        assert!(matches!(
            FileDialogPermit::acquire(&active),
            Err(LinuxFileDialogError::RestartRequired)
        ));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod dialog_thread_tests {
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
        time::Duration,
    };

    use super::off_main_thread;

    struct Unpark(std::thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }

    /// Polls until the future is ready, parked until its waker fires.
    fn wait<T>(mut future: std::pin::Pin<&mut impl Future<Output = T>>) -> T {
        let waker = Waker::from(std::sync::Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "the dialog never answered");
            std::thread::park_timeout(left);
        }
    }

    #[test]
    fn an_open_dialog_does_not_hold_the_calling_thread() {
        let (close, closed) = std::sync::mpsc::channel::<()>();
        let caller = format!("{:?}", std::thread::current().id());
        let mut future = pin!(off_main_thread(move || {
            let _ = closed.recv();
            format!("{:?}", std::thread::current().id())
        }));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        close.send(()).unwrap();
        assert_ne!(wait(future), caller);
    }

    #[test]
    fn a_dialog_that_ends_without_an_answer_counts_as_dismissed() {
        let future = pin!(off_main_thread(|| -> bool {
            panic!("the dialog process failed")
        }));
        assert!(!wait(future));
    }
}
