//! `cap-desktop://` deep-link actions -- the gpui port of
//! `apps/desktop/src-tauri/src/deeplink_actions.rs`.
//!
//! The URL grammar is byte-identical to the Tauri app's: an action deep link
//! is `<scheme>://action?value=<url-encoded JSON>`, where the JSON is the
//! serde form of [`DeepLinkAction`] (externally tagged, `snake_case` variant
//! names). The scheme itself is deliberately not checked -- the Tauri parser
//! (`deeplink_actions.rs:155-183`) discriminates on the *host* alone, so
//! `cap-desktop://` and `cap://` both work, and any URL whose host is not
//! `action` is either "not ours" ([`ActionParseFromUrlError::NotAction`], the
//! login callback's host is `auth`) or malformed. No URL is ever *built* from
//! these parts, so the userinfo/port authority-injection class that bit the
//! web session endpoint (2026-08, the `port=pwn@evil.example` takeover) has no
//! sink here -- but the host match is still exact, never a substring, and every
//! parse failure is a dropped action, never a panic: this input arrives
//! straight from the OS on behalf of whatever wrote the URL.
//!
//! Delivery, and how it maps onto the Tauri app's two paths:
//!
//! * **App already running.** Tauri receives the URL through
//!   `tauri_plugin_deep_link`'s `on_open_url` (`lib.rs:5601-5603`); on macOS
//!   that plugin is a GURL AppleEvent handler, and this app installs its own in
//!   [`crate::platform::install_url_scheme_handler`], which forwards every URL
//!   to [`submit_deep_link`]. A URL opened while the app runs never spawns a
//!   second instance on macOS -- the AppleEvent goes to the running process.
//! * **App launched by the URL.** Tauri's single-instance plugin hands the new
//!   launch's `cap-desktop://` argv to the surviving old instance
//!   (`lib.rs:5193-5204`). Linux and Windows forward action URLs to the
//!   surviving instance; [`init`] reads argv on the initial launch. On macOS the
//!   launch URL additionally arrives as the same GURL event once the run loop
//!   starts; both roads feed one channel, and the channel buffers until the
//!   drain task exists, so neither ordering loses the action.
//!
//! Screenshots have their own short form, `cap-desktop://screenshot/<name>`
//! ([`ScreenshotUrlAction`]), named like the shortcut slots so launchers and
//! scripts can call them without JSON. Both forms pass the same URL scheme
//! API gate ([`crate::url_api`]) and the same queue.
//!
//! URL commands run in order. Local opens can proceed while a link awaits consent.

#[cfg(target_os = "macos")]
pub(crate) mod consent;
mod stop;
pub(crate) use stop::invalidate as invalidate_stop;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use cap_recording::feeds::camera::DeviceOrModelID;
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::{
    app_windows,
    feeds::{Feeds, SelectedCamera},
    i18n::tr,
    library, recording,
    screenshot_entry::ShotAction,
    session::{Phase, RecordingSession},
    settings_window::Page,
};

/// `CaptureArea` (`deeplink_actions.rs:18-25`). Debug-gated exactly as it is
/// over there: area capture via deep link is a harness affordance, not a
/// shipping surface.
#[cfg(debug_assertions)]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CaptureArea {
    screen: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// `CaptureMode` (`deeplink_actions.rs:27-36`): the screen and window are
/// addressed by *name*, resolved against the live target lists at execution
/// time, matching the Tauri lookup verbatim.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    Screen(String),
    Window(String),
    #[cfg(debug_assertions)]
    Area(Box<CaptureArea>),
    #[cfg(debug_assertions)]
    CameraOnly,
    #[cfg(debug_assertions)]
    AudioOnly,
}

/// `CameraPreviewShape` (`src-tauri/src/camera.rs:161-168`), mirrored here so
/// the debug `set_camera_preview_state` payload deserializes identically.
#[cfg(debug_assertions)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameraPreviewShape {
    #[default]
    Round,
    Square,
    Full,
}

/// `CameraPreviewState` (`src-tauri/src/camera.rs:170-177`). `background_blur`
/// keeps its `#[serde(default)]` and its `cap_project` type, so the accepted
/// JSON is the Tauri app's exactly.
#[cfg(debug_assertions)]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CameraPreviewState {
    pub size: f32,
    pub shape: CameraPreviewShape,
    pub mirrored: bool,
    #[serde(default)]
    pub background_blur: cap_project::BackgroundBlurMode,
}

/// `DeepLinkAction` (`deeplink_actions.rs:38-67`), variant for variant,
/// including which ones exist only under `debug_assertions`. `mode` uses
/// `cap_recording::RecordingMode` -- the exact type the Tauri enum embeds --
/// so `"studio"`/`"instant"`/`"screenshot"` all *parse*; the screenshot case
/// is then refused at execution with the Tauri app's own error (its
/// `start_recording` returns "Use take_screenshot for screenshots",
/// `src-tauri/src/recording.rs:1699-1704`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DeepLinkAction {
    StartRecording {
        capture_mode: CaptureMode,
        camera: Option<DeviceOrModelID>,
        mic_label: Option<String>,
        capture_system_audio: bool,
        mode: cap_recording::RecordingMode,
    },
    StartDefaultRecording {
        #[serde(default)]
        mode: Option<cap_recording::RecordingMode>,
    },
    StopRecording,
    #[cfg(debug_assertions)]
    PauseRecording,
    #[cfg(debug_assertions)]
    ResumeRecording,
    #[cfg(debug_assertions)]
    SwitchMicrophone {
        mic_label: Option<String>,
    },
    #[cfg(debug_assertions)]
    OpenCamera {
        camera: DeviceOrModelID,
    },
    #[cfg(debug_assertions)]
    SetCameraPreviewState {
        state: CameraPreviewState,
    },
    OpenEditor {
        project_path: PathBuf,
    },
    OpenSettings {
        page: Option<String>,
    },
}

/// `ActionParseFromUrlError` (`deeplink_actions.rs:148-153`).
#[derive(Debug, PartialEq, Eq)]
pub enum ActionParseFromUrlError {
    ParseFailed(String),
    Invalid,
    NotAction,
}

impl TryFrom<&Url> for DeepLinkAction {
    type Error = ActionParseFromUrlError;

    /// `deeplink_actions.rs:158-182`, verbatim. The `file://` branch is the
    /// macOS "open with Cap" path; this binary registers no document types so
    /// only tests reach it today, but the grammar stays whole.
    fn try_from(url: &Url) -> Result<Self, Self::Error> {
        #[cfg(target_os = "macos")]
        if url.scheme() == "file" {
            return url
                .to_file_path()
                .map(|project_path| Self::OpenEditor { project_path })
                .map_err(|_| ActionParseFromUrlError::Invalid);
        }

        match url.domain() {
            Some("action") => {}
            Some(_) => return Err(ActionParseFromUrlError::NotAction),
            None => return Err(ActionParseFromUrlError::Invalid),
        }

        let params = url.query_pairs().collect::<HashMap<_, _>>();
        let json_value = params
            .get("value")
            .ok_or(ActionParseFromUrlError::Invalid)?;
        let action: Self = serde_json::from_str(json_value)
            .map_err(|e| ActionParseFromUrlError::ParseFailed(e.to_string()))?;
        Ok(action)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotUrlAction {
    Shot(ShotAction),
    PinLast,
}

const fn shot(action: ShotAction) -> ScreenshotUrlAction {
    ScreenshotUrlAction::Shot(action)
}

pub const SCREENSHOT_URL_ACTIONS: [(&str, ScreenshotUrlAction); 10] = [
    ("area", shot(ShotAction::Area)),
    ("window", shot(ShotAction::Window)),
    ("fullscreen", shot(ShotAction::Fullscreen)),
    ("previous", shot(ShotAction::PreviousArea)),
    ("all-in-one", shot(ShotAction::AllInOne)),
    ("scrolling", shot(ShotAction::Scrolling)),
    ("timer", shot(ShotAction::SelfTimer)),
    ("text", shot(ShotAction::Text)),
    ("history", shot(ShotAction::CaptureHistory)),
    ("pin-last", ScreenshotUrlAction::PinLast),
];

impl ScreenshotUrlAction {
    pub fn name(self) -> &'static str {
        SCREENSHOT_URL_ACTIONS
            .iter()
            .find(|(_, action)| *action == self)
            .map_or("", |(name, _)| name)
    }

    /// The exact name and nothing else: no query, fragment, credentials or
    /// further path, so a URL means one thing only.
    fn from_url(url: &Url) -> Result<Self, ActionParseFromUrlError> {
        let name = url.path().strip_prefix('/').unwrap_or_default();
        let name = name.strip_suffix('/').unwrap_or(name);
        if url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return Err(ActionParseFromUrlError::Invalid);
        }
        SCREENSHOT_URL_ACTIONS
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, action)| *action)
            .ok_or(ActionParseFromUrlError::Invalid)
    }

    fn url(self) -> String {
        format!("cap-desktop://screenshot/{}", self.name())
    }

    fn captures_at_once(self) -> bool {
        matches!(
            self,
            Self::Shot(ShotAction::Fullscreen | ShotAction::PreviousArea)
        )
    }

    fn execute(self, cx: &mut App) {
        match self {
            Self::Shot(action) if self.captures_at_once() => {
                crate::screenshot_entry::run_from_link(action, cx)
            }
            Self::Shot(action) => crate::screenshot_entry::run(action, cx),
            Self::PinLast => crate::pinned_screenshots::pin_last_screenshot(cx),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum UrlAction {
    Action(DeepLinkAction),
    Screenshot(ScreenshotUrlAction),
    Command(crate::url_commands::Command),
    OpenImage(PathBuf),
}

impl From<DeepLinkAction> for UrlAction {
    fn from(action: DeepLinkAction) -> Self {
        Self::Action(action)
    }
}

/// Exact host match, like [`DeepLinkAction::try_from`]: `action`,
/// `screenshot` and `settings` are ours, anything else (the sign-in
/// callback's `auth`) is [`ActionParseFromUrlError::NotAction`]. A bare
/// screenshot name keeps its own exact parser; a name with parameters, or a
/// newer one, is a [`crate::url_commands::Command`].
pub fn parse_url(url: &Url) -> Result<UrlAction, ActionParseFromUrlError> {
    match url.domain() {
        Some("screenshot") => ScreenshotUrlAction::from_url(url)
            .map(UrlAction::Screenshot)
            .or_else(|_| {
                crate::url_commands::parse_screenshot(url)
                    .map(UrlAction::Command)
                    .map_err(|_| ActionParseFromUrlError::Invalid)
            }),
        Some("settings") => crate::url_commands::parse_settings(url)
            .map(UrlAction::Command)
            .map_err(|_| ActionParseFromUrlError::Invalid),
        _ => DeepLinkAction::try_from(url).map(UrlAction::Action),
    }
}

#[derive(Debug, PartialEq)]
enum QueuedAction {
    DeepLink(DeepLinkAction),
    Stop(stop::Request),
    /// A file Cap was asked to open (Finder, Open Recent, the Dock icon,
    /// `open -a`): the user's own choice, never a command from another app.
    FileOpen(DeepLinkAction),
    ImageOpen(PathBuf),
    /// The Services menu: the person's own choice, like a file open.
    #[cfg(target_os = "macos")]
    Service(ServiceItem, crate::image_open::Then),
    Screenshot(ScreenshotUrlAction),
    Command(crate::url_commands::Command),
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    Reopen,
}

impl QueuedAction {
    /// The command the URL scheme API prompt shows, for actions another app
    /// can send. A reopen or a file open is the user's own and is never gated.
    fn gated_command(&self) -> Option<String> {
        match self {
            Self::FileOpen(_) | Self::ImageOpen(_) => None,
            #[cfg(target_os = "macos")]
            Self::Service(..) => None,
            Self::Stop(_) => Self::DeepLink(DeepLinkAction::StopRecording).gated_command(),
            Self::DeepLink(link) => Some(format!(
                "cap-desktop://action?value={}",
                serde_json::to_string(link).unwrap_or_default()
            )),
            Self::Screenshot(action) => Some(action.url()),
            Self::Command(command) => Some(command.url()),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::Reopen => None,
        }
    }

    fn needs_screenshot_entries(&self) -> bool {
        #[cfg(target_os = "macos")]
        if matches!(self, Self::Service(..)) {
            return true;
        }
        matches!(
            self,
            Self::Screenshot(_) | Self::Command(_) | Self::ImageOpen(_)
        )
    }

    fn dispatch(self, cx: &mut App) {
        #[cfg(target_os = "linux")]
        if crate::screenshot::CAPTURE_VISIBILITY.try_read().is_err() {
            return;
        }
        tracing::info!("executing Cap action");
        if let Err(error) = self.execute(cx) {
            tracing::error!(%error, "failed to handle deep link action");
        }
    }

    fn execute(self, cx: &mut App) -> Result<(), String> {
        match self {
            Self::DeepLink(action) | Self::FileOpen(action) => action.execute(cx),
            Self::Stop(_) => Err("An external stop requires confirmation".into()),
            Self::Screenshot(action) => {
                action.execute(cx);
                Ok(())
            }
            Self::Command(command) => {
                command.execute(cx);
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Self::Service(ServiceItem::File(path), then) => {
                crate::image_open::open(path, then, false, cx);
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Self::Service(ServiceItem::Skipped(opened), _) => {
                crate::text_capture::show_services_limit(opened, cx);
                Ok(())
            }
            Self::ImageOpen(path) => {
                crate::image_open::open(path, crate::image_open::Then::Edit, false, cx);
                Ok(())
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::Reopen => {
                app_windows::handle_dock_reopen(cx);
                Ok(())
            }
        }
    }
}

/// Set once the screenshot entries are registered (`capture_startup`, after
/// the main window's first frame). A screenshot URL that opened Cap waits for
/// it in the queue, so it never runs before its hook exists.
static SCREENSHOT_ENTRIES_READY: AtomicBool = AtomicBool::new(false);

fn screenshot_entries_ready_signal() -> &'static (flume::Sender<()>, flume::Receiver<()>) {
    static SIGNAL: OnceLock<(flume::Sender<()>, flume::Receiver<()>)> = OnceLock::new();
    SIGNAL.get_or_init(flume::unbounded)
}

pub fn screenshot_entries_ready() {
    SCREENSHOT_ENTRIES_READY.store(true, Ordering::Release);
    let _ = screenshot_entries_ready_signal().0.send(());
}

type Submission = (QueuedAction, u64);

/// The action queue. Unbounded and created on first touch, so URLs submitted
/// before [`init`] runs (the launch AppleEvent, argv) wait for the drain task
/// instead of being dropped -- the buffering the Tauri app gets from its
/// executor being managed before `on_open_url` is wired.
fn channel() -> &'static (flume::Sender<Submission>, flume::Receiver<Submission>) {
    static CHANNEL: OnceLock<(flume::Sender<Submission>, flume::Receiver<Submission>)> =
        OnceLock::new();
    CHANNEL.get_or_init(flume::unbounded)
}

fn enqueue(action: QueuedAction) -> bool {
    channel()
        .0
        .send((action, crate::url_api::switch_revision()))
        .is_ok()
}

pub(crate) fn submit_action(action: DeepLinkAction) {
    tracing::info!("queueing deep link action");
    let queued = match action {
        DeepLinkAction::StopRecording => {
            let Some(request) = stop::Request::new() else {
                return;
            };
            QueuedAction::Stop(request)
        }
        other => QueuedAction::DeepLink(other),
    };
    if !enqueue(queued) {
        tracing::error!("failed to queue deep link action");
    }
}

pub(crate) fn submit_url_action(action: UrlAction) {
    match action {
        UrlAction::Action(action) => submit_action(action),
        UrlAction::Screenshot(action) => {
            tracing::info!(action = action.name(), "queueing screenshot URL action");
            if !enqueue(QueuedAction::Screenshot(action)) {
                tracing::error!("failed to queue screenshot URL action");
            }
        }
        UrlAction::Command(command) => {
            tracing::info!("queueing a Cap URL command");
            if !enqueue(QueuedAction::Command(command)) {
                tracing::error!("failed to queue a Cap URL command");
            }
        }
        UrlAction::OpenImage(path) => {
            tracing::info!("queueing a file open");
            if !enqueue(QueuedAction::ImageOpen(path)) {
                tracing::error!("failed to queue a file open");
            }
        }
    }
}

/// Windows "Open with" and Linux desktop entries pass a path where macOS sends
/// an open-file event; the path becomes the same `file://` open.
pub fn launch_argument(argument: String) -> String {
    let path = std::path::Path::new(&argument);
    if crate::image_open::check_path(path).is_ok()
        && let Ok(url) = Url::from_file_path(path)
    {
        return url.to_string();
    }
    argument
}

fn local_file_path(url: &Url) -> Option<PathBuf> {
    if url.scheme() != "file" || url.host_str().is_some() {
        return None;
    }
    // url 2.5 asserts that Windows file URLs produce absolute paths, even for a bare drive.
    #[cfg(windows)]
    url.path_segments()?.nth(1)?;
    url.to_file_path().ok()
}

pub fn image_file_url(raw: &str) -> Option<PathBuf> {
    let url = Url::parse(raw).ok()?;
    let path = local_file_path(&url)?;
    crate::image_open::check_path(&path).ok()?;
    Some(path)
}

/// A `file://` URL is a file to open, routed apart from `cap-desktop://`
/// commands so the URL scheme API setting never applies to it.
fn file_open(url: &Url) -> Option<QueuedAction> {
    let path = local_file_path(url)?;
    if crate::image_open::has_image_extension(&path) {
        Some(QueuedAction::ImageOpen(path))
    } else if cfg!(target_os = "macos") {
        Some(QueuedAction::FileOpen(DeepLinkAction::OpenEditor {
            project_path: path,
        }))
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
pub(crate) enum ServiceItem {
    File(PathBuf),
    /// More images were selected than Cap takes at once; this many opened.
    Skipped(usize),
}

#[cfg(target_os = "macos")]
pub(crate) fn submit_service(item: ServiceItem, then: crate::image_open::Then) {
    tracing::info!(then = then.name(), "queueing a Services menu open");
    if !enqueue(QueuedAction::Service(item, then)) {
        tracing::error!("failed to queue a Services menu open");
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn submit_reopen() -> bool {
    enqueue(QueuedAction::Reopen)
}

/// The one entry point for a URL handed over by the OS -- what
/// `platform::install_url_scheme_handler`'s AppleEvent handler calls. Safe
/// from any thread; does no gpui work itself.
///
/// Every URL is first forwarded to the sign-in flow ([`crate::auth`]), whose
/// slot only exists during an active sign-in and filters for its own
/// `token`/`api_key` parameters -- the pre-existing behavior of the handler,
/// unchanged. Action parsing happens on top.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn submit_deep_link(raw: &str) {
    crate::auth::submit_deep_link(raw);
    submit_action_url(raw);
}

/// Parse-and-queue half of [`submit_deep_link`]; also the argv path in
/// [`init`], which skips the auth forward because `main` already routes
/// token-bearing arguments there.
///
/// Error reporting mirrors `deeplink_actions::handle`
/// (`deeplink_actions.rs:107-133`) with one deliberate deviation: the failed
/// URL's *content* is never logged, only its shape -- an auth callback that
/// lands in the `Invalid` arm must not write its token into the log.
fn submit_action_url(raw: &str) {
    if raw.is_empty() {
        return;
    }
    let Ok(url) = Url::parse(raw) else {
        tracing::debug!("deep link is not a URL; ignored");
        return;
    };
    if url.scheme() == "file" {
        if let Some(open) = file_open(&url)
            && !enqueue(open)
        {
            tracing::error!("failed to queue a file open");
        }
        return;
    }
    match parse_url(&url) {
        Ok(action) => submit_url_action(action),
        Err(ActionParseFromUrlError::ParseFailed(message)) => {
            tracing::error!(
                scheme = url.scheme(),
                host = url.host_str().unwrap_or_default(),
                %message,
                "failed to parse deep link action"
            );
        }
        Err(ActionParseFromUrlError::Invalid) => {
            tracing::error!(
                scheme = url.scheme(),
                host = url.host_str().unwrap_or_default(),
                "invalid deep link format"
            );
        }
        // Likely login action, not handled here -- the auth slot got it.
        Err(ActionParseFromUrlError::NotAction) => {}
    }
}

/// Wire the executor: scan the initial launch argv for action URLs, then
/// start the drain task that runs each queued action on the main thread with
/// a clean borrow. Called once from [`crate::app_windows::init`], after the
/// window registry the actions dispatch into exists.
pub fn init(cx: &mut App) {
    stop::observe(cx);
    #[cfg(target_os = "macos")]
    crate::mac_services::install();
    for argument in std::env::args().skip(1) {
        if argument.starts_with("cap-desktop://") || argument.starts_with("cap://") {
            submit_action_url(&argument);
        } else if cfg!(not(target_os = "macos")) {
            let argument = launch_argument(argument);
            if image_file_url(&argument).is_some() {
                submit_action_url(&argument);
            }
        }
    }

    let rx = channel().1.clone();
    let (gate, gated) = flume::unbounded();
    cx.spawn(async move |cx| {
        while let Ok((action, revision)) = rx.recv_async().await {
            if action.needs_screenshot_entries()
                && !SCREENSHOT_ENTRIES_READY.load(Ordering::Acquire)
            {
                let _ = screenshot_entries_ready_signal().1.recv_async().await;
            }
            if let Some(command) = action.gated_command() {
                if gate.send((action, command, revision)).is_err() {
                    tracing::error!("failed to queue a Cap URL command");
                }
            } else {
                cx.update(|cx| action.dispatch(cx));
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok((action, command, submitted_revision)) = gated.recv_async().await {
            if submitted_revision != crate::url_api::switch_revision() {
                continue;
            }
            let stop_target = if let QueuedAction::Stop(request) = &action {
                if request.switch_revision != crate::url_api::switch_revision() {
                    continue;
                }
                let Some(ticket) = cx.update(|cx| request.target(cx)) else {
                    continue;
                };
                Some((ticket, request))
            } else {
                None
            };
            #[cfg(target_os = "linux")]
            if let Some((target, request)) = &stop_target
                && !cx.update(|cx| crate::app_windows::link_stop_prompt_safe(cx))
            {
                request.review_without_window(target, cx).await;
                continue;
            }
            match crate::url_api::current_gate() {
                crate::url_api::Gate::Run => {}
                crate::url_api::Gate::Drop => {
                    tracing::info!("URL scheme API is off; action dropped");
                    continue;
                }
                crate::url_api::Gate::Ask => {
                    let revision = crate::url_api::switch_revision();
                    #[cfg(not(target_os = "macos"))]
                    let allow = if let Some((_, request)) = &stop_target {
                        let Some(allow) = request.ask(&command, cx).await else {
                            continue;
                        };
                        allow
                    } else {
                        cx.background_executor()
                            .spawn(async move { crate::url_api::ask(&command) })
                            .await
                    };
                    #[cfg(target_os = "macos")]
                    let Some(allow) = consent::ask(
                        &command,
                        stop_target.as_ref().map(|(ticket, _)| ticket.as_ref()),
                        cx,
                    )
                    .await
                    else {
                        continue;
                    };
                    if revision != crate::url_api::switch_revision()
                        || crate::url_api::current_gate() != crate::url_api::Gate::Ask
                        || stop_target.as_ref().is_some_and(|(ticket, _)| {
                            !cx.update(|cx| {
                                RecordingSession::global(cx)
                                    .read(cx)
                                    .confirmation_is_current(ticket)
                            })
                        })
                    {
                        continue;
                    }
                    crate::url_api::remember_answer(allow);
                    if !allow {
                        tracing::info!("URL scheme API turned off from its prompt");
                        continue;
                    }
                }
            }
            if let Some((target, request)) = stop_target {
                let revision = request.switch_revision;
                if !cx.update(|cx| link_stop_is_current(&target, revision, cx)) {
                    continue;
                }
                #[cfg(not(target_os = "macos"))]
                let confirmed = request.confirm_stop(cx).await;
                #[cfg(target_os = "macos")]
                let confirmed = consent::confirm_stop(&target, cx).await;
                if confirmed {
                    cx.update(|cx| {
                        if link_stop_is_current(&target, revision, cx) {
                            RecordingSession::global(cx).update(cx, |session, cx| session.stop(cx));
                        }
                    });
                }
                continue;
            }
            cx.update(|cx| action.dispatch(cx));
        }
    })
    .detach();
}

fn link_stop_is_current(
    target: &crate::session::RecordingConfirmationTicket,
    revision: u64,
    cx: &App,
) -> bool {
    link_stop_allowed(
        RecordingSession::global(cx)
            .read(cx)
            .confirmation_is_current(target),
        crate::url_api::current_gate(),
        revision,
        crate::url_api::switch_revision(),
    )
}

fn link_stop_allowed(
    current: bool,
    permission: crate::url_api::Gate,
    revision: u64,
    current_revision: u64,
) -> bool {
    current && permission == crate::url_api::Gate::Run && revision == current_revision
}

pub(crate) fn stop_recording(cx: &mut App) {
    let main = cx.global::<app_windows::AppWindows>().main;
    let _ = main.update(cx, |view, _, cx| {
        view.cancel_deep_link_start();
        cx.notify();
    });
    let session = RecordingSession::global(cx);
    dispatch_recording_stop(
        session.read(cx).phase,
        app_windows::clean_capture_owned(cx),
        cx,
        app_windows::cancel_clean_capture,
        |cx| {
            if session.read(cx).phase == Phase::Idle {
                app_windows::abort_editor_recording_flow(cx);
                app_windows::dismiss_cancelled_recording_area(cx);
            } else {
                session.update(cx, |session, cx| session.stop(cx));
            }
        },
    );
}

fn resolve_screen_capture_target(
    name: &str,
    primary_display: impl FnOnce() -> scap_targets::DisplayId,
    cursor_display: impl FnOnce() -> Option<scap_targets::DisplayId>,
    named_display: impl FnOnce() -> Option<scap_targets::DisplayId>,
) -> Result<ScreenCaptureTarget, String> {
    let id = match name {
        "default" | "primary" => primary_display(),
        "cursor" => cursor_display().unwrap_or_else(primary_display),
        _ => named_display().ok_or_else(|| format!("No screen with name \"{name}\""))?,
    };
    Ok(ScreenCaptureTarget::Display { id })
}

fn dispatch_recording_stop<C>(
    phase: Phase,
    clean_capture_owned: bool,
    context: &mut C,
    cancel_preflight: impl FnOnce(&mut C),
    stop_session: impl FnOnce(&mut C),
) {
    if phase == Phase::Idle && clean_capture_owned {
        cancel_preflight(context);
    } else {
        stop_session(context);
    }
}

impl DeepLinkAction {
    /// `DeepLinkAction::execute` (`deeplink_actions.rs:186-296`), arm for arm,
    /// against this app's counterparts: the session and feeds globals where
    /// the Tauri arms call commands on `ArcLock<App>`, and
    /// [`crate::app_windows`] where they call `ShowCapWindow`.
    pub fn execute(self, cx: &mut App) -> Result<(), String> {
        match self {
            DeepLinkAction::StartRecording {
                capture_mode,
                camera,
                mic_label,
                capture_system_audio,
                mode,
            } => {
                // The name -> target resolution, verbatim from
                // `deeplink_actions.rs:200-231`.
                let target_label = capture_mode_label(&capture_mode);
                let capture_target: ScreenCaptureTarget = match capture_mode {
                    CaptureMode::Screen(name) => resolve_screen_capture_target(
                        &name,
                        || scap_targets::Display::primary().id(),
                        || scap_targets::Display::get_containing_cursor().map(|d| d.id()),
                        || {
                            cap_recording::screen_capture::list_displays()
                                .into_iter()
                                .find(|(s, _)| s.name == name)
                                .map(|(s, _)| s.id)
                        },
                    )?,
                    CaptureMode::Window(name) => cap_recording::screen_capture::list_windows()
                        .into_iter()
                        .find(|(w, _)| w.name == name)
                        .map(|(w, _)| ScreenCaptureTarget::Window { id: w.id })
                        .ok_or(format!("No window with name \"{}\"", name))?,
                    #[cfg(debug_assertions)]
                    CaptureMode::Area(area) => {
                        if area.width <= 0.0 || area.height <= 0.0 {
                            return Err("Area width and height must be positive".to_string());
                        }
                        let screen = cap_recording::screen_capture::list_displays()
                            .into_iter()
                            .find(|(display, _)| display.name == area.screen)
                            .map(|(display, _)| display.id)
                            .ok_or(format!("No screen with name \"{}\"", area.screen))?;
                        ScreenCaptureTarget::Area {
                            screen,
                            bounds: scap_targets::bounds::LogicalBounds::new(
                                scap_targets::bounds::LogicalPosition::new(area.x, area.y),
                                scap_targets::bounds::LogicalSize::new(area.width, area.height),
                            ),
                        }
                    }
                    #[cfg(debug_assertions)]
                    CaptureMode::CameraOnly => ScreenCaptureTarget::CameraOnly,
                    #[cfg(debug_assertions)]
                    CaptureMode::AudioOnly => ScreenCaptureTarget::AudioOnly,
                };

                let mode = match mode {
                    cap_recording::RecordingMode::Studio => recording::RecordingMode::Studio,
                    cap_recording::RecordingMode::Instant => recording::RecordingMode::Instant,
                    // The Tauri parser admits it and its `start_recording`
                    // refuses it (`recording.rs:1699-1704`); same split here.
                    cap_recording::RecordingMode::Screenshot => {
                        return Err("Use take_screenshot for screenshots".to_string());
                    }
                };

                let main = cx.global::<app_windows::AppWindows>().main;
                let permit = main
                    .update(cx, |view, _, cx| view.prepare_deep_link_start(cx))
                    .map_err(|_| "The recording window is unavailable".to_string())??;
                let selection = camera.clone().map(camera_selection);
                if !permit.is_current(cx) {
                    let _ = main.update(cx, |view, _, _| view.finish_deep_link_start(&permit));
                    return Err("Recording preparation is no longer current".into());
                }

                let detail = start_confirmation_detail(
                    mode,
                    &target_label,
                    mic_label.as_deref(),
                    selection.as_ref().map(|camera| camera.label.as_str()),
                    capture_system_audio,
                );
                app_windows::show_main_window(cx);
                cx.activate(true);
                let answer = main.update(cx, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Info,
                        tr::main::link_start::title(),
                        Some(&detail),
                        &[
                            gpui::PromptButton::ok(tr::main::link_start::start()),
                            gpui::PromptButton::cancel(tr::common::cancel()),
                        ],
                        cx,
                    )
                });
                let Ok(answer) = answer else {
                    let _ = main.update(cx, |view, _, _| view.finish_deep_link_start(&permit));
                    return Err("The recording window is unavailable".into());
                };
                cx.spawn(async move |cx| {
                    let confirmed = answer.await == Ok(0);
                    cx.update(|cx| {
                        if !confirmed || !permit.is_current(cx) {
                            let _ = main.update(cx, |view, _, cx| {
                                view.finish_deep_link_start(&permit);
                                cx.notify();
                            });
                            return;
                        }
                        start_confirmed_link_recording(
                            main,
                            permit,
                            StartRequest {
                                mode,
                                target: capture_target,
                                camera,
                                selection,
                                mic_label,
                                capture_system_audio,
                            },
                            cx,
                        );
                    });
                })
                .detach();
                Ok(())
            }
            DeepLinkAction::StartDefaultRecording { mode } => {
                let mode = match mode {
                    Some(cap_recording::RecordingMode::Studio) => {
                        Some(crate::main_window::Mode::Studio)
                    }
                    Some(cap_recording::RecordingMode::Instant) => {
                        Some(crate::main_window::Mode::Instant)
                    }
                    Some(cap_recording::RecordingMode::Screenshot) => {
                        return Err("Use take_screenshot for screenshots".to_string());
                    }
                    None => None,
                };
                crate::hotkeys::start_default_recording(mode, cx)
            }
            DeepLinkAction::StopRecording => Err("An external stop requires confirmation".into()),
            // `pause_recording` / `resume_recording`
            // (`src-tauri/src/recording.rs:2421-2444`) are directional and
            // no-ops without a live recording; the session only exposes the
            // bar's toggle, so the direction is enforced here.
            #[cfg(debug_assertions)]
            DeepLinkAction::PauseRecording => {
                RecordingSession::global(cx).update(cx, |session, cx| {
                    if matches!(
                        session.phase,
                        crate::session::Phase::Recording { paused: false }
                    ) {
                        session.toggle_pause(cx);
                    }
                });
                Ok(())
            }
            #[cfg(debug_assertions)]
            DeepLinkAction::SwitchMicrophone { mic_label } => {
                RecordingSession::global(cx).update(cx, |session, cx| {
                    session.switch_input(crate::session::InputRequest::Microphone(mic_label), cx);
                });
                Ok(())
            }
            #[cfg(debug_assertions)]
            DeepLinkAction::ResumeRecording => {
                RecordingSession::global(cx).update(cx, |session, cx| {
                    if session.is_paused() {
                        session.toggle_pause(cx);
                    }
                });
                Ok(())
            }
            // `set_camera_input(Some)` + the native preview: `Feeds::set_camera`
            // is both halves here -- the gpui camera window *is* the native
            // preview, and `set_camera` opens it. The
            // `instant-mode-harness-camera-opened` emits are webview harness
            // signals with no consumer in this app.
            #[cfg(debug_assertions)]
            DeepLinkAction::OpenCamera { camera } => {
                let selection = camera_selection(camera);
                Feeds::global(cx).update(cx, |feeds, cx| feeds.set_camera(Some(selection), cx));
                Ok(())
            }
            // `set_camera_preview_state`: persist the state, then bounce the
            // bubble if it is up -- the gpui camera window reads its chrome
            // state at construction (`CameraWindow::new`), so a reopen is the
            // live-apply seam.
            #[cfg(debug_assertions)]
            DeepLinkAction::SetCameraPreviewState { state } => {
                let shape = match state.shape {
                    CameraPreviewShape::Round => crate::store::CameraShape::Round,
                    CameraPreviewShape::Square => crate::store::CameraShape::Square,
                    CameraPreviewShape::Full => crate::store::CameraShape::Full,
                };
                let background_blur = match state.background_blur {
                    cap_project::BackgroundBlurMode::Off => crate::store::BlurMode::Off,
                    cap_project::BackgroundBlurMode::Light => crate::store::BlurMode::Light,
                    cap_project::BackgroundBlurMode::Heavy => crate::store::BlurMode::Heavy,
                    cap_project::BackgroundBlurMode::Remove => crate::store::BlurMode::Remove,
                };
                crate::store::update(|persisted| {
                    persisted.camera_window = Some(crate::store::CameraWindowState {
                        size: state.size,
                        shape,
                        mirrored: state.mirrored,
                        background_blur,
                    });
                });
                if cx.global::<app_windows::AppWindows>().camera.is_some() {
                    app_windows::close_camera_window(cx);
                    app_windows::open_camera_window(cx);
                }
                Ok(())
            }
            // `open_project_from_path` (`src-tauri/src/lib.rs:6877-6907`):
            // studio bundles go to the editor after the status gate, instant
            // bundles open their mp4 in the system player and hide the main
            // window. The meta load is also the validation seam for this
            // OS-supplied path -- anything that is not a readable `.cap`
            // bundle fails here and opens nothing.
            DeepLinkAction::OpenEditor { project_path } => {
                use cap_project::{RecordingMeta, RecordingMetaInner, StudioRecordingStatus};

                #[cfg(windows)]
                if !project_path.to_str().is_some_and(is_local_drive_path) {
                    return Err("Links can only open recordings on a local drive".to_string());
                }

                if crate::library::is_screenshot_bundle(&project_path) {
                    cx.defer(move |cx| {
                        app_windows::open_screenshot_editor_without_done(project_path, cx)
                    });
                    return Ok(());
                }

                if !project_meta_is_readable(&project_path) {
                    return Err("The project has no readable recording-meta.json".to_string());
                }
                let meta =
                    RecordingMeta::load_for_project(&project_path).map_err(|v| v.to_string())?;
                match &meta.inner {
                    RecordingMetaInner::Studio(studio) => {
                        let recording_now = RecordingSession::active_project_dir_in(cx)
                            .is_some_and(|active| active == project_path);
                        if matches!(studio.status(), StudioRecordingStatus::InProgress)
                            && recording_now
                        {
                            return Err("Recording in progress".to_string());
                        }
                        // Deferred like `activate_recent`: `open_editor` opens
                        // a window, which must not happen from inside an
                        // entity update.
                        cx.defer(move |cx| app_windows::open_editor(project_path, cx));
                    }
                    RecordingMetaInner::Instant(_) => {
                        if let Some(mp4_path) = instant_video(&project_path) {
                            library::open_with_system(&mp4_path, cx);
                            app_windows::hide_main_window(cx);
                        }
                    }
                }
                Ok(())
            }
            // `ShowCapWindow::Settings { page }`. The Tauri window navigates
            // to `/settings/{page}` and an unknown slug is a dead route; here
            // an unknown (or absent) slug lands on General, the settings
            // window's own default.
            DeepLinkAction::OpenSettings { page } => {
                let page = page
                    .as_deref()
                    .and_then(Page::from_slug)
                    .unwrap_or(Page::General);
                app_windows::open_settings(page, cx);
                Ok(())
            }
        }
    }
}

struct StartRequest {
    mode: recording::RecordingMode,
    target: ScreenCaptureTarget,
    camera: Option<DeviceOrModelID>,
    selection: Option<SelectedCamera>,
    mic_label: Option<String>,
    capture_system_audio: bool,
}

fn start_confirmed_link_recording(
    main: gpui::WindowHandle<crate::main_window::MainWindow>,
    permit: crate::main_window::RecordingStartPermit,
    request: StartRequest,
    cx: &mut App,
) {
    let StartRequest {
        mode,
        target,
        camera,
        selection,
        mic_label,
        capture_system_audio,
    } = request;
    Feeds::global(cx).update(cx, |feeds, cx| {
        feeds.set_camera(selection, cx);
        feeds.set_microphone(mic_label.clone(), cx);
    });

    // Deferred behind `set_camera`'s own deferred `open_camera_window`, so a
    // studio start finds the bubble already open and excludes it from
    // capture (`begin_recording`'s `camera_window_number` read). gpui flushes
    // deferred callbacks in FIFO order.
    cx.defer(move |cx| {
        if !permit.is_current(cx) {
            let _ = main.update(cx, |view, _, _| view.finish_deep_link_start(&permit));
            return;
        }
        let (camera_feed, mic_feed, mic_meter, input_readiness, device_settings) = {
            let feeds = Feeds::global(cx);
            feeds.update(cx, |feeds, cx| feeds.resume_camera_preview(cx));
            let feeds = feeds.read(cx);
            (
                feeds.camera_actor(),
                feeds.mic_actor(),
                feeds.mic_meter(),
                feeds.input_readiness(),
                feeds.requested_device_settings(),
            )
        };
        if main
            .update(cx, |view, _, cx| {
                view.start_recording_config_with_permit(
                    recording::StartConfig {
                        instant_account: mode.instant_account(),
                        instant_resolution_choice: None,
                        mode,
                        target,
                        device_settings,
                        input_readiness,
                        microphone: mic_label,
                        camera,
                        camera_picture: None,
                        system_audio: capture_system_audio,
                        excluded_windows: Vec::new(),
                        camera_feed,
                        mic_feed,
                        mic_meter,
                        #[cfg(target_os = "linux")]
                        linux_instant_camera: None,
                        #[cfg(target_os = "linux")]
                        linux_instant_picture: None,
                        start_gate: None,
                    },
                    permit.clone(),
                    cx,
                )
            })
            .is_err()
        {
            permit.cancel();
        }
    });
}

/// An opened project's `recording-meta.json` is read on the UI thread, so it
/// must be a regular file (a cloud placeholder counts, a link does not) with
/// a size far above anything a project writes.
fn project_meta_is_readable(project_path: &std::path::Path) -> bool {
    const MAX_PROJECT_META_BYTES: u64 = 256 * 1024 * 1024;
    project_path
        .join("recording-meta.json")
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_PROJECT_META_BYTES)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn is_local_drive_path(path: &str) -> bool {
    let path = path.replace('/', "\\");
    let rest = path.strip_prefix("\\\\?\\").unwrap_or(&path);
    let bytes = rest.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Plays only the project's own video. `symlink_metadata` reports links and
/// Windows junctions as neither file nor directory, while a cloud placeholder
/// that holds the file locally (OneDrive Files On-Demand) still opens.
fn instant_video(project_path: &Path) -> Option<PathBuf> {
    let content = project_path.join("content");
    let video = content.join("output.mp4");
    let local = content
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
        && video
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0);
    local.then_some(video)
}

fn capture_mode_label(mode: &CaptureMode) -> String {
    match mode {
        CaptureMode::Screen(name) | CaptureMode::Window(name) => name.clone(),
        #[cfg(debug_assertions)]
        CaptureMode::Area(area) => area.screen.clone(),
        #[cfg(debug_assertions)]
        CaptureMode::CameraOnly => tr::main::target::camera_only().to_string(),
        #[cfg(debug_assertions)]
        CaptureMode::AudioOnly => tr::main::target::audio_only().to_string(),
    }
}

fn start_confirmation_detail(
    mode: recording::RecordingMode,
    target: &str,
    microphone: Option<&str>,
    camera: Option<&str>,
    system_audio: bool,
) -> String {
    let none = tr::main::link_start::none();
    let mut lines = vec![
        tr::main::link_start::requested().to_string(),
        String::new(),
        match mode {
            recording::RecordingMode::Studio => tr::main::link_start::studio(target),
            recording::RecordingMode::Instant => tr::main::link_start::instant(target),
        },
        tr::main::link_start::microphone(microphone.unwrap_or(none)),
        tr::main::link_start::camera(camera.unwrap_or(none)),
    ];
    if system_audio {
        lines.push(tr::main::link_start::system_audio().to_string());
    }
    lines.join("\n")
}

fn camera_selection(id: DeviceOrModelID) -> SelectedCamera {
    let info = cap_camera::list_cameras().find(|info| match &id {
        DeviceOrModelID::DeviceID(device) => info.device_id() == device,
        DeviceOrModelID::ModelID(model) => info.model_id() == Some(model),
    });
    SelectedCamera {
        device_id: info
            .as_ref()
            .map(|info| info.device_id().to_string())
            .unwrap_or_else(|| match &id {
                DeviceOrModelID::DeviceID(device) => device.clone(),
                DeviceOrModelID::ModelID(_) => String::new(),
            }),
        model_id: info
            .as_ref()
            .and_then(|info| info.model_id().cloned())
            .or_else(|| match &id {
                DeviceOrModelID::ModelID(model) => Some(model.clone()),
                DeviceOrModelID::DeviceID(_) => None,
            }),
        label: info
            .as_ref()
            .map(|info| info.display_name().to_string())
            .unwrap_or_else(|| match &id {
                DeviceOrModelID::DeviceID(device) => device.clone(),
                DeviceOrModelID::ModelID(_) => {
                    crate::i18n::tr::main::device::fallback_camera().to_string()
                }
            }),
        id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finder, Open Recent and the Dock open files with `file://` URLs:
    /// they never reach the URL scheme API prompt or its setting. A command
    /// link that asks for the same editor still does.
    #[cfg(target_os = "macos")]
    #[test]
    fn file_opens_are_never_gated_and_command_links_are() {
        let file = Url::parse("file:///tmp/Project%20One.cap").unwrap();
        let open = file_open(&file).expect("a file open");
        assert!(matches!(
            open,
            QueuedAction::FileOpen(DeepLinkAction::OpenEditor { .. })
        ));
        assert_eq!(open.gated_command(), None);
        let image = Url::parse("file:///tmp/shot.png").unwrap();
        assert_eq!(
            file_open(&image).and_then(|open| open.gated_command()),
            None
        );

        let link = Url::parse(
            "cap-desktop://action?value=%7B%22open_editor%22%3A%7B%22project_path%22%3A%22%2Ftmp%2Fx.cap%22%7D%7D",
        )
        .unwrap();
        assert!(file_open(&link).is_none());
        let Ok(UrlAction::Action(action)) = parse_url(&link) else {
            panic!("an action link")
        };
        assert!(QueuedAction::DeepLink(action).gated_command().is_some());
    }

    #[test]
    fn every_screenshot_url_names_its_slot() {
        let expected = [
            ("area", shot(ShotAction::Area)),
            ("window", shot(ShotAction::Window)),
            ("fullscreen", shot(ShotAction::Fullscreen)),
            ("previous", shot(ShotAction::PreviousArea)),
            ("all-in-one", shot(ShotAction::AllInOne)),
            ("scrolling", shot(ShotAction::Scrolling)),
            ("timer", shot(ShotAction::SelfTimer)),
            ("text", shot(ShotAction::Text)),
            ("history", shot(ShotAction::CaptureHistory)),
            ("pin-last", ScreenshotUrlAction::PinLast),
        ];
        for (name, action) in expected {
            for scheme in ["cap-desktop", "cap"] {
                for raw in [
                    format!("{scheme}://screenshot/{name}"),
                    format!("{scheme}://screenshot/{name}/"),
                ] {
                    let url = Url::parse(&raw).unwrap();
                    assert_eq!(parse_url(&url), Ok(UrlAction::Screenshot(action)), "{raw}");
                }
            }
            assert_eq!(action.name(), name);
            assert_eq!(action.url(), format!("cap-desktop://screenshot/{name}"));
        }
    }

    #[test]
    fn only_bare_links_that_capture_at_once_are_link_captures() {
        let at_once: Vec<_> = SCREENSHOT_URL_ACTIONS
            .iter()
            .filter(|(_, action)| action.captures_at_once())
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(at_once, ["fullscreen", "previous"]);
    }

    #[test]
    fn screenshot_urls_accept_only_the_exact_name() {
        for raw in [
            "cap-desktop://screenshot",
            "cap-desktop://screenshot/",
            "cap-desktop://screenshot/Area",
            "cap-desktop://screenshot/area/copy",
            "cap-desktop://screenshot//area",
            "cap-desktop://screenshot/area?value=1",
            "cap-desktop://screenshot/area#x",
            "cap-desktop://user@screenshot/area",
            "cap-desktop://screenshot:1/area",
            "cap-desktop://screenshot/record",
            "cap-desktop://screenshot/toggle-desktop-icons",
        ] {
            let url = Url::parse(raw).unwrap();
            assert_eq!(
                parse_url(&url),
                Err(ActionParseFromUrlError::Invalid),
                "{raw}"
            );
        }
        for raw in [
            "cap-desktop://screenshots/area",
            "cap-desktop://auth?token=x",
        ] {
            let url = Url::parse(raw).unwrap();
            assert_eq!(
                parse_url(&url),
                Err(ActionParseFromUrlError::NotAction),
                "{raw}"
            );
        }
    }

    #[test]
    fn commands_with_parameters_are_gated_and_bare_names_unchanged() {
        let bare = Url::parse("cap-desktop://screenshot/area").unwrap();
        assert_eq!(
            parse_url(&bare),
            Ok(UrlAction::Screenshot(shot(ShotAction::Area)))
        );
        for raw in [
            "cap-desktop://screenshot/area?x=1&y=2&width=30&height=40&then=copy",
            "cap-desktop://screenshot/desktop-icons?set=hide",
            "cap-desktop://screenshot/bring-back",
            "cap-desktop://settings/screenshots",
        ] {
            let url = Url::parse(raw).unwrap();
            let Ok(UrlAction::Command(command)) = parse_url(&url) else {
                panic!("{raw} is a command")
            };
            assert_eq!(
                QueuedAction::Command(command.clone()).gated_command(),
                Some(command.url())
            );
            assert!(QueuedAction::Command(command).needs_screenshot_entries());
        }
        for raw in [
            "cap-desktop://screenshot/area?then=upload",
            "cap-desktop://screenshot/area?x=1",
            "cap-desktop://settings/nowhere",
        ] {
            let url = Url::parse(raw).unwrap();
            assert_eq!(
                parse_url(&url),
                Err(ActionParseFromUrlError::Invalid),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_file_authority_cannot_supply_actions() {
        let url =
            Url::parse_with_params("file://action/", &[("value", "\"stop_recording\"")]).unwrap();
        assert!(file_open(&url).is_none());
        assert!(image_file_url(url.as_str()).is_none());
        for raw in ["file://server/", "file://server/share/image.png"] {
            assert!(file_open(&Url::parse(raw).unwrap()).is_none());
            assert!(image_file_url(raw).is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_bare_drive_cannot_supply_a_file() {
        for raw in ["file:///C:", "file:///C%3A"] {
            assert!(file_open(&Url::parse(raw).unwrap()).is_none());
            assert!(image_file_url(raw).is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn opened_projects_need_a_regular_metadata_file() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project.cap");
        let meta = project.join("recording-meta.json");
        std::fs::create_dir(&project).unwrap();
        assert!(!project_meta_is_readable(&project));

        let elsewhere = root.path().join("elsewhere.json");
        std::fs::write(&elsewhere, b"{}").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &meta).unwrap();
        assert!(!project_meta_is_readable(&project));

        std::fs::remove_file(&meta).unwrap();
        std::fs::File::create(&meta)
            .unwrap()
            .set_len(256 * 1024 * 1024 + 1)
            .unwrap();
        assert!(!project_meta_is_readable(&project));

        std::fs::write(&meta, b"{}").unwrap();
        assert!(project_meta_is_readable(&project));
    }

    #[test]
    fn image_files_open_as_images() {
        let root = if cfg!(windows) {
            "file:///C:/"
        } else {
            "file:///"
        };
        for name in ["shot.png", "Photo.JPG", "scan.tiff", "pic.webp"] {
            let url = Url::parse(&format!("{root}tmp/{name}")).unwrap();
            let open = file_open(&url).expect("an image open");
            assert!(matches!(open, QueuedAction::ImageOpen(_)), "{name}");
            assert_eq!(open.gated_command(), None);
            assert!(open.needs_screenshot_entries());
        }
    }

    #[test]
    fn launch_arguments_turn_image_paths_into_file_opens() {
        let path = if cfg!(windows) {
            r"C:\Shots\My Shot.png"
        } else {
            "/Shots/My Shot.png"
        };
        let url = launch_argument(path.to_string());
        assert!(url.starts_with("file:///"), "{url}");
        assert_eq!(image_file_url(&url), Some(PathBuf::from(path)));
        for other in [
            "cap-desktop://screenshot/area",
            "--foreground",
            "relative.png",
            "/Shots/notes.txt",
            "/Shots/../shot.png",
        ] {
            assert_eq!(launch_argument(other.to_string()), other);
        }
        assert_eq!(image_file_url("cap-desktop://screenshot/area"), None);
        assert_eq!(image_file_url("file:///Shots/notes.txt"), None);
    }

    #[test]
    fn action_urls_still_parse_as_before() {
        let url = Url::parse("cap-desktop://action?value=%22stop_recording%22").unwrap();
        assert_eq!(
            parse_url(&url),
            Ok(UrlAction::Action(DeepLinkAction::StopRecording))
        );
    }

    /// Screenshot URLs go through the URL scheme API gate with their own
    /// URL as the command the prompt shows.
    #[test]
    fn screenshot_urls_are_gated_like_action_urls() {
        for (name, action) in SCREENSHOT_URL_ACTIONS {
            assert_eq!(
                QueuedAction::Screenshot(action).gated_command(),
                Some(format!("cap-desktop://screenshot/{name}"))
            );
        }
        assert_eq!(
            QueuedAction::DeepLink(DeepLinkAction::StopRecording).gated_command(),
            Some("cap-desktop://action?value=\"stop_recording\"".to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn instant_projects_play_only_their_own_video_file() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("instant.cap");
        let video = project.join("content/output.mp4");
        std::fs::create_dir_all(project.join("content")).unwrap();
        assert_eq!(instant_video(&project), None);

        let elsewhere = root.path().join("elsewhere.mp4");
        std::fs::write(&elsewhere, b"video").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &video).unwrap();
        assert_eq!(instant_video(&project), None);

        std::fs::remove_file(&video).unwrap();
        std::fs::create_dir(&video).unwrap();
        assert_eq!(instant_video(&project), None);

        std::fs::remove_dir(&video).unwrap();
        std::fs::write(&video, b"").unwrap();
        assert_eq!(instant_video(&project), None);

        std::fs::write(&video, b"video").unwrap();
        assert_eq!(instant_video(&project), Some(video.clone()));

        let linked = root.path().join("linked.cap");
        std::fs::create_dir(&linked).unwrap();
        std::os::unix::fs::symlink(project.join("content"), linked.join("content")).unwrap();
        assert_eq!(instant_video(&linked), None);
    }

    #[test]
    fn open_editor_paths_must_be_on_a_local_drive() {
        for local in [
            r"C:\Users\me\Documents\Cap\My Recording.cap",
            r"d:\Recordings\clip.cap",
            "C:/Users/me/clip.cap",
            r"\\?\C:\Users\me\clip.cap",
        ] {
            assert!(is_local_drive_path(local), "{local}");
        }
        for remote in [
            r"\\server\share\clip.cap",
            "//server/share/clip.cap",
            r"\\?\UNC\server\share\clip.cap",
            r"\\.\C:\clip.cap",
            r"\\.\pipe\clip",
            r"\??\UNC\server\share\clip.cap",
            r"\server\share\clip.cap",
            r"clip.cap",
            r"..\clip.cap",
            "",
            "C",
        ] {
            assert!(!is_local_drive_path(remote), "{remote}");
        }
    }

    #[test]
    fn link_start_confirmation_names_every_input() {
        let studio = start_confirmation_detail(
            recording::RecordingMode::Studio,
            "Display 1",
            Some("USB Mic"),
            None,
            true,
        );
        assert!(studio.contains("Display 1"), "{studio}");
        assert!(studio.contains("USB Mic"), "{studio}");
        assert!(studio.contains(tr::main::link_start::none()), "{studio}");
        assert!(
            studio.contains(tr::main::link_start::system_audio()),
            "{studio}"
        );
        let instant = start_confirmation_detail(
            recording::RecordingMode::Instant,
            "Window",
            None,
            Some("FaceTime HD Camera"),
            false,
        );
        assert!(instant.contains("FaceTime HD Camera"), "{instant}");
        assert!(
            !instant.contains(tr::main::link_start::system_audio()),
            "{instant}"
        );
        assert_eq!(
            studio.lines().next(),
            Some(tr::main::link_start::requested())
        );
        assert_ne!(studio.lines().nth(2), instant.lines().nth(2));
    }

    #[test]
    fn external_stop_requires_current_recording_and_url_permission() {
        use crate::url_api::Gate;
        assert!(link_stop_allowed(true, Gate::Run, 3, 3));
        assert!(!link_stop_allowed(false, Gate::Run, 3, 3));
        assert!(!link_stop_allowed(true, Gate::Ask, 3, 3));
        assert!(!link_stop_allowed(true, Gate::Drop, 3, 3));
        assert!(!link_stop_allowed(true, Gate::Run, 3, 5));
    }

    #[test]
    fn stop_dispatch_cancels_idle_preflight_and_preserves_live_session_stop() {
        for phase in [
            Phase::Idle,
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            for owned in [false, true] {
                let mut effects = (0, 0);
                dispatch_recording_stop(
                    phase,
                    owned,
                    &mut effects,
                    |effects| effects.0 += 1,
                    |effects| effects.1 += 1,
                );
                assert_eq!(
                    effects,
                    if phase == Phase::Idle && owned {
                        (1, 0)
                    } else {
                        (0, 1)
                    }
                );
            }
        }
    }

    #[test]
    fn forwarded_actions_wait_in_the_existing_queue_until_dispatch() {
        let expected = [
            DeepLinkAction::OpenSettings { page: None },
            DeepLinkAction::OpenEditor {
                project_path: "/tmp/forwarded-recording.cap".into(),
            },
        ];
        for action in &expected {
            submit_action(action.clone());
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert!(submit_reopen());
        for action in expected {
            assert_eq!(
                channel().1.try_recv().unwrap().0,
                QueuedAction::DeepLink(action)
            );
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert_eq!(channel().1.try_recv().unwrap().0, QueuedAction::Reopen);
        assert!(channel().1.is_empty());
    }

    #[test]
    fn private_reopen_is_not_a_public_deep_link_action() {
        for value in ["\"reopen\"", "{\"reopen\":{}}"] {
            let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();
            assert!(DeepLinkAction::try_from(&url).is_err());
        }
    }

    // -- The Tauri parser's own tests (`deeplink_actions.rs:299-514`),
    // -- unchanged except for crate paths, so grammar drift fails loudly.

    #[test]
    fn parses_stop_recording_action_url() {
        let url = Url::parse("cap-desktop://action?value=%22stop_recording%22").unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::StopRecording)
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn parses_open_camera_action_url() {
        let value = serde_json::json!({
            "open_camera": {
                "camera": { "DeviceID": "camera-1" }
            }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::OpenCamera {
                camera: DeviceOrModelID::DeviceID("camera-1".to_string())
            })
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn parses_camera_preview_state_action_url() {
        let value = serde_json::json!({
            "set_camera_preview_state": {
                "state": {
                    "size": 400.0,
                    "shape": "full",
                    "mirrored": true,
                    "background_blur": "heavy"
                }
            }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::SetCameraPreviewState {
                state: CameraPreviewState {
                    size: 400.0,
                    shape: CameraPreviewShape::Full,
                    mirrored: true,
                    background_blur: cap_project::BackgroundBlurMode::Heavy,
                }
            })
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn parses_pause_and_resume_action_urls() {
        let pause_url = Url::parse("cap-desktop://action?value=%22pause_recording%22").unwrap();
        let resume_url = Url::parse("cap-desktop://action?value=%22resume_recording%22").unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&pause_url),
            Ok(DeepLinkAction::PauseRecording)
        );
        assert_eq!(
            DeepLinkAction::try_from(&resume_url),
            Ok(DeepLinkAction::ResumeRecording)
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn parses_switch_microphone_action_urls() {
        let parse = |value: serde_json::Value| {
            let mut url = Url::parse("cap-desktop://action").unwrap();
            url.query_pairs_mut()
                .append_pair("value", &value.to_string());
            DeepLinkAction::try_from(&url)
        };
        assert_eq!(
            parse(serde_json::json!({ "switch_microphone": { "mic_label": "USB Mic" } })),
            Ok(DeepLinkAction::SwitchMicrophone {
                mic_label: Some("USB Mic".into())
            })
        );
        assert_eq!(
            parse(serde_json::json!({ "switch_microphone": { "mic_label": null } })),
            Ok(DeepLinkAction::SwitchMicrophone { mic_label: None })
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn parses_area_recording_action_url() {
        let value = serde_json::json!({
            "start_recording": {
                "capture_mode": {
                    "area": {
                        "screen": "Built-in Retina Display",
                        "x": 10.0,
                        "y": 20.0,
                        "width": 800.0,
                        "height": 600.0
                    }
                },
                "camera": { "DeviceID": "camera-1" },
                "mic_label": "microphone-1",
                "capture_system_audio": false,
                "mode": "instant"
            }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::StartRecording {
                capture_mode: CaptureMode::Area(Box::new(CaptureArea {
                    screen: "Built-in Retina Display".to_string(),
                    x: 10.0,
                    y: 20.0,
                    width: 800.0,
                    height: 600.0,
                })),
                camera: Some(DeviceOrModelID::DeviceID("camera-1".to_string())),
                mic_label: Some("microphone-1".to_string()),
                capture_system_audio: false,
                mode: cap_recording::RecordingMode::Instant,
            })
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn parses_camera_only_recording_action_url() {
        let value = serde_json::json!({
            "start_recording": {
                "capture_mode": "camera_only",
                "camera": { "DeviceID": "camera-1" },
                "mic_label": "microphone-1",
                "capture_system_audio": false,
                "mode": "studio"
            }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::StartRecording {
                capture_mode: CaptureMode::CameraOnly,
                camera: Some(DeviceOrModelID::DeviceID("camera-1".to_string())),
                mic_label: Some("microphone-1".to_string()),
                capture_system_audio: false,
                mode: cap_recording::RecordingMode::Studio,
            })
        );
    }

    #[test]
    fn parses_start_default_recording_action_urls() {
        let default_url = Url::parse(
            "cap-desktop://action?value=%7B%22start_default_recording%22%3A%7B%7D%7D",
        )
        .unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&default_url),
            Ok(DeepLinkAction::StartDefaultRecording { mode: None })
        );

        let studio_url = Url::parse(
            "cap-desktop://action?value=%7B%22start_default_recording%22%3A%7B%22mode%22%3A%22studio%22%7D%7D",
        )
        .unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&studio_url),
            Ok(DeepLinkAction::StartDefaultRecording {
                mode: Some(cap_recording::RecordingMode::Studio),
            })
        );
    }

    #[test]
    fn resolves_screen_aliases_and_cursor_fallback() {
        let display_id = |id: &str| -> scap_targets::DisplayId { id.parse().unwrap() };
        let target_json = |target: &ScreenCaptureTarget| serde_json::to_value(target).unwrap();
        let expected = |id: &str| {
            serde_json::json!({
                "variant": "display",
                "id": display_id(id),
            })
        };

        for alias in ["default", "primary"] {
            let target = resolve_screen_capture_target(
                alias,
                || display_id("1"),
                || panic!("cursor lookup should not run for {alias}"),
                || panic!("named lookup should not run for {alias}"),
            )
            .unwrap();
            assert_eq!(target_json(&target), expected("1"));
        }

        let cursor_target = resolve_screen_capture_target(
            "cursor",
            || panic!("primary fallback should not run when cursor display exists"),
            || Some(display_id("2")),
            || panic!("named lookup should not run for cursor"),
        )
        .unwrap();
        assert_eq!(target_json(&cursor_target), expected("2"));

        let fallback_target = resolve_screen_capture_target(
            "cursor",
            || display_id("1"),
            || None,
            || panic!("named lookup should not run for cursor"),
        )
        .unwrap();
        assert_eq!(target_json(&fallback_target), expected("1"));

        let named_target = resolve_screen_capture_target(
            "Odyssey G93SC",
            || panic!("primary lookup should not run for named screen"),
            || panic!("cursor lookup should not run for named screen"),
            || Some(display_id("3")),
        )
        .unwrap();
        assert_eq!(target_json(&named_target), expected("3"));

        let Err(missing) = resolve_screen_capture_target(
            "Missing Display",
            || display_id("1"),
            || None,
            || None,
        ) else {
            panic!("expected missing display error");
        };
        assert_eq!(missing, "No screen with name \"Missing Display\"");
    }

    #[test]
    fn parses_start_recording_action_url_default_and_cursor_screen() {
        let display_id = |id: &str| -> scap_targets::DisplayId { id.parse().unwrap() };
        let target_json = |target: &ScreenCaptureTarget| serde_json::to_value(target).unwrap();
        let expected = |id: &str| {
            serde_json::json!({
                "variant": "display",
                "id": display_id(id),
            })
        };

        for (screen_alias, cursor_id, expected_id) in [
            ("default", Some("2"), "1"),
            ("primary", Some("2"), "1"),
            ("cursor", Some("2"), "2"),
            ("cursor", None, "1"),
        ] {
            let value = serde_json::json!({
                "start_recording": {
                    "capture_mode": { "screen": screen_alias },
                    "camera": null,
                    "mic_label": null,
                    "capture_system_audio": true,
                    "mode": "instant"
                }
            })
            .to_string();
            let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();
            let Ok(DeepLinkAction::StartRecording {
                capture_mode: CaptureMode::Screen(name),
                camera: None,
                mic_label: None,
                capture_system_audio: true,
                mode: cap_recording::RecordingMode::Instant,
            }) = DeepLinkAction::try_from(&url)
            else {
                panic!("expected start recording screen action for {screen_alias}");
            };

            let target = resolve_screen_capture_target(
                &name,
                || display_id("1"),
                || cursor_id.map(display_id),
                || panic!("named lookup should not run for {screen_alias}"),
            )
            .unwrap();
            assert_eq!(target_json(&target), expected(expected_id));
        }
    }

    #[test]
    fn parses_start_recording_action_url() {
        let url = Url::parse(
            "cap-desktop://action?value=%7B%22start_recording%22%3A%7B%22capture_mode%22%3A%7B%22screen%22%3A%22Odyssey%20G93SC%22%7D%2C%22camera%22%3Anull%2C%22mic_label%22%3A%22Shure%20MV7%2B%22%2C%22capture_system_audio%22%3Atrue%2C%22mode%22%3A%22studio%22%7D%7D",
        )
        .unwrap();

        let Ok(DeepLinkAction::StartRecording {
            capture_mode,
            camera,
            mic_label,
            capture_system_audio,
            mode,
        }) = DeepLinkAction::try_from(&url)
        else {
            panic!("expected start recording action");
        };

        assert_eq!(
            capture_mode,
            CaptureMode::Screen("Odyssey G93SC".to_string())
        );
        assert_eq!(camera, None);
        assert_eq!(mic_label.as_deref(), Some("Shure MV7+"));
        assert!(capture_system_audio);
        assert_eq!(mode, cap_recording::RecordingMode::Studio);
    }

    #[test]
    fn parses_start_recording_action_with_camera_device_id() {
        let value = serde_json::json!({
            "start_recording": {
                "capture_mode": { "screen": "Odyssey G93SC" },
                "camera": { "DeviceID": "camera-1" },
                "mic_label": "Shure MV7+",
                "capture_system_audio": true,
                "mode": "studio"
            }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();

        let Ok(DeepLinkAction::StartRecording {
            camera,
            mic_label,
            capture_system_audio,
            ..
        }) = DeepLinkAction::try_from(&url)
        else {
            panic!("expected start recording action");
        };

        assert_eq!(
            camera,
            Some(DeviceOrModelID::DeviceID("camera-1".to_string()))
        );
        assert_eq!(mic_label.as_deref(), Some("Shure MV7+"));
        assert!(capture_system_audio);
    }

    #[test]
    fn rejects_non_action_host() {
        let url = Url::parse("cap-desktop://login?value=%22stop_recording%22").unwrap();

        assert_eq!(
            DeepLinkAction::try_from(&url),
            Err(ActionParseFromUrlError::NotAction)
        );
    }

    // -- This port's own coverage: the editor/settings shapes the Tauri file
    // -- never wrote tests for, and hostile input.

    #[test]
    fn parses_open_editor_and_open_settings_urls() {
        let editor = serde_json::json!({
            "open_editor": { "project_path": "/tmp/My Recording.cap" }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", editor)]).unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::OpenEditor {
                project_path: PathBuf::from("/tmp/My Recording.cap"),
            })
        );

        let settings = serde_json::json!({ "open_settings": { "page": "hotkeys" } }).to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", settings)]).unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::OpenSettings {
                page: Some("hotkeys".to_string()),
            })
        );

        let settings = serde_json::json!({ "open_settings": { "page": null } }).to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", settings)]).unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::OpenSettings { page: None })
        );
    }

    /// Screenshot mode parses -- the type is `cap_recording::RecordingMode`,
    /// same as the Tauri enum -- and is refused later, at execution.
    #[test]
    fn parses_screenshot_mode() {
        let value = serde_json::json!({
            "start_recording": {
                "capture_mode": { "screen": "Display" },
                "camera": null,
                "mic_label": null,
                "capture_system_audio": false,
                "mode": "screenshot"
            }
        })
        .to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();

        let Ok(DeepLinkAction::StartRecording { mode, .. }) = DeepLinkAction::try_from(&url) else {
            panic!("expected start recording action");
        };
        assert_eq!(mode, cap_recording::RecordingMode::Screenshot);
    }

    /// Malformed shapes are all `Err`, never a panic: this parser eats
    /// whatever the OS relays.
    #[test]
    fn rejects_malformed_urls() {
        // No authority at all -> no domain -> Invalid.
        let url = Url::parse("cap-desktop:action?value=%22stop_recording%22").unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Err(ActionParseFromUrlError::Invalid)
        );

        // Right host, no `value` parameter.
        let url = Url::parse("cap-desktop://action").unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Err(ActionParseFromUrlError::Invalid)
        );

        // `value` present but empty / not JSON / unknown action.
        for value in ["", "not json", "\"unknown_action\"", "{}", "[1,2,3]"] {
            let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();
            assert!(
                matches!(
                    DeepLinkAction::try_from(&url),
                    Err(ActionParseFromUrlError::ParseFailed(_))
                ),
                "value {value:?} should fail to parse"
            );
        }

        // A known action with the wrong payload shape.
        let value = serde_json::json!({ "start_recording": { "capture_mode": 42 } }).to_string();
        let url = Url::parse_with_params("cap-desktop://action", &[("value", value)]).unwrap();
        assert!(matches!(
            DeepLinkAction::try_from(&url),
            Err(ActionParseFromUrlError::ParseFailed(_))
        ));
    }

    /// Any host other than exactly `action` is not ours -- the host is
    /// compared whole, never substring-matched, so `action.evil.example`
    /// cannot smuggle an action in.
    #[test]
    fn rejects_foreign_hosts() {
        for hostile in [
            "cap-desktop://evil.example?value=%22stop_recording%22",
            "cap-desktop://action.evil.example?value=%22stop_recording%22",
            "cap-desktop://xaction?value=%22stop_recording%22",
        ] {
            let url = Url::parse(hostile).unwrap();
            assert_eq!(
                DeepLinkAction::try_from(&url),
                Err(ActionParseFromUrlError::NotAction),
                "{hostile} must not parse as an action"
            );
        }
    }

    /// The Tauri parser discriminates on `Url::domain()`, which ignores the
    /// authority's userinfo and port -- so `user@action:8080` still reads as
    /// host `action`. Reproduced (and pinned) rather than tightened: nothing
    /// here ever *builds* a URL from these parts, which is where the
    /// port-injection class lives, and diverging would break URLs the
    /// shipping app accepts.
    #[test]
    fn authority_decorations_match_tauri() {
        for accepted in [
            "cap-desktop://action:8080?value=%22stop_recording%22",
            "cap-desktop://user@action?value=%22stop_recording%22",
        ] {
            let url = Url::parse(accepted).unwrap();
            assert_eq!(
                DeepLinkAction::try_from(&url),
                Ok(DeepLinkAction::StopRecording),
                "{accepted} parses on the Tauri grammar"
            );
        }
    }

    /// A nesting bomb is an `Err`, not a crash: the enum deserializer rejects
    /// the wrong shape immediately, and serde_json's own recursion limit
    /// backstops anything that gets deeper. Pinned so a hand-rolled parser
    /// can never regress this into a stack overflow.
    #[test]
    fn hostile_json_does_not_panic() {
        let bomb = format!("{}{}", "[".repeat(400), "]".repeat(400));
        let url = Url::parse_with_params("cap-desktop://action", &[("value", bomb)]).unwrap();
        assert!(matches!(
            DeepLinkAction::try_from(&url),
            Err(ActionParseFromUrlError::ParseFailed(_))
        ));

        let nul = "\"stop_recording\u{0}\"";
        let url = Url::parse_with_params("cap-desktop://action", &[("value", nul)]).unwrap();
        assert!(DeepLinkAction::try_from(&url).is_err());
    }

    /// The macOS `file://` branch: a local path becomes `OpenEditor`; a
    /// remote-host file URL does not convert to a path and is rejected.
    #[cfg(target_os = "macos")]
    #[test]
    fn file_urls_open_the_editor() {
        let url = Url::parse("file:///tmp/My%20Recording.cap").unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Ok(DeepLinkAction::OpenEditor {
                project_path: PathBuf::from("/tmp/My Recording.cap"),
            })
        );

        let url = Url::parse("file://evil.example/tmp/foo.cap").unwrap();
        assert_eq!(
            DeepLinkAction::try_from(&url),
            Err(ActionParseFromUrlError::Invalid)
        );
    }
}
