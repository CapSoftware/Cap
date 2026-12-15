//! OS permission checks -- `src-tauri/src/permissions.rs`, without Tauri.
//!
//! macOS is the only platform that gates onboarding on these. Windows and
//! Linux report [`OSPermissionStatus::NotNeeded`] for every row, matching
//! `do_permissions_check` over there.
//!
//! ## Detection, and why it is cheap
//!
//! Every check here is a preflight API: `CGPreflightScreenCaptureAccess` for
//! screen recording, `AXIsProcessTrusted` for accessibility, and
//! `AVCaptureDevice.authorizationStatus(for:)` for camera / microphone. None
//! of them prompt, and none of them materialise anything. `SCShareableContent`
//! must never be polled -- the Tauri app once polled it for permission state at
//! 250ms and leaked the whole window/app/display graph per call (~137KB, issue
//! #2023, the 82GB incident). It is only asked once a screen-recording
//! preflight passes, to confirm the grant is real, and a success is cached
//! (see [`screen_capture`]).
//!
//! ## Status model
//!
//! The AV authorization statuses are surfaced distinctly the way the Tauri
//! app surfaces them: `notDetermined` maps to [`OSPermissionStatus::NotDetermined`]
//! (the "Grant" button -- requesting will show the system prompt), while
//! `denied` and `restricted` both map to [`OSPermissionStatus::Denied`] (the
//! "Open Settings" button -- the system prompt will never appear again).
//! Screen recording and accessibility only expose a boolean, so an
//! un-granted one is `NotDetermined` until a request cycle for it has
//! actually failed -- the per-permission `attempted` flags in
//! [`classify`] are this module's version of Tauri's `initial_check`.

use crate::i18n::tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OSPermission {
    ScreenRecording,
    Accessibility,
    /// Keystrokes. Before macOS 27.3 Accessibility covers reading key state;
    /// from 27.3 Input Monitoring is the grant that does it without the
    /// System & App Protection Override warnings (issue #4410).
    InputMonitoring,
    Microphone,
    Camera,
}

/// How many permissions [`OSPermission::ALL`] holds, for per-row arrays.
pub const PERMISSION_COUNT: usize = 5;

impl OSPermission {
    pub const ALL: &'static [Self; PERMISSION_COUNT] = &[
        Self::ScreenRecording,
        Self::Accessibility,
        Self::InputMonitoring,
        Self::Microphone,
        Self::Camera,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ScreenRecording => "Screen Recording",
            Self::Accessibility => "Accessibility",
            Self::InputMonitoring => "Input Monitoring",
            Self::Microphone => "Microphone",
            Self::Camera => "Camera",
        }
    }

    /// English, like the other recording errors; `i18n::messages` translates
    /// it where it is shown.
    pub fn unavailable_message(self) -> String {
        format!(
            "{} access is unavailable. Allow Cap in System Settings > Privacy & Security > {}, then select the device again.",
            self.label(),
            self.label()
        )
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ScreenRecording => tr::permission::name::screen_recording(),
            Self::Accessibility => tr::permission::name::accessibility(),
            Self::InputMonitoring => tr::permission::name::input_monitoring(),
            Self::Microphone => tr::permission::name::microphone(),
            Self::Camera => tr::permission::name::camera(),
        }
    }

    /// Screen recording and accessibility gate the app; mic and camera are
    /// optional. Same split as the Tauri app's `necessary_granted`, except
    /// that accessibility is optional where grants are Settings-only.
    pub fn required(self) -> bool {
        self.required_when(grants_are_settings_only())
    }

    fn required_when(self, settings_only: bool) -> bool {
        match self {
            Self::ScreenRecording => true,
            Self::Accessibility => !settings_only,
            Self::InputMonitoring | Self::Microphone | Self::Camera => false,
        }
    }

    /// The exact System Settings pane, verbatim from
    /// `macos_permission_settings_url` in the Tauri app.
    #[cfg(any(target_os = "macos", test))]
    fn settings_url(self) -> &'static str {
        match self {
            Self::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::InputMonitoring => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
            Self::Microphone => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
            }
            Self::Camera => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OSPermissionStatus {
    /// This platform does not require this permission.
    NotNeeded,
    /// The user has neither granted nor denied it -- requesting will prompt.
    /// (Tauri calls this `Empty`.)
    NotDetermined,
    Granted,
    /// Denied or restricted -- the system prompt will not appear again, only
    /// System Settings can change it.
    Denied,
}

impl OSPermissionStatus {
    pub fn permitted(self) -> bool {
        matches!(self, Self::Granted | Self::NotNeeded)
    }
}

/// `AVAuthorizationStatus`, surfaced whole so `restricted` and `denied` stay
/// distinguishable up to the classification step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAuthorization {
    NotDetermined,
    Restricted,
    Denied,
    Authorized,
}

impl MediaAuthorization {
    /// The Tauri mapping: `notDetermined` -> prompt-able, `authorized` ->
    /// granted, `denied` / `restricted` -> Settings-only.
    pub fn status(self) -> OSPermissionStatus {
        match self {
            Self::Authorized => OSPermissionStatus::Granted,
            Self::NotDetermined => OSPermissionStatus::NotDetermined,
            Self::Denied | Self::Restricted => OSPermissionStatus::Denied,
        }
    }
}

/// One preflight sweep, before classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawPermissions {
    pub screen_granted: bool,
    pub accessibility_granted: bool,
    /// `IOHIDCheckAccess` for listen events, which, unlike the other boolean
    /// APIs, tells an explicit denial apart from never asked.
    pub input_monitoring: MediaAuthorization,
    pub microphone: MediaAuthorization,
    pub camera: MediaAuthorization,
}

/// Which boolean-API permissions have been through a failed request cycle,
/// flipping them from "Grant" to "Open Settings". Camera and microphone do
/// not need this: AV reports `notDetermined` vs `denied` directly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttemptedFlags {
    pub screen: bool,
    pub accessibility: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OSPermissionsCheck {
    pub screen_recording: OSPermissionStatus,
    pub accessibility: OSPermissionStatus,
    pub input_monitoring: OSPermissionStatus,
    pub microphone: OSPermissionStatus,
    pub camera: OSPermissionStatus,
}

impl OSPermissionsCheck {
    pub fn get(self, permission: OSPermission) -> OSPermissionStatus {
        match permission {
            OSPermission::ScreenRecording => self.screen_recording,
            OSPermission::Accessibility => self.accessibility,
            OSPermission::InputMonitoring => self.input_monitoring,
            OSPermission::Microphone => self.microphone,
            OSPermission::Camera => self.camera,
        }
    }

    pub fn necessary_granted(self) -> bool {
        self.screen_recording.permitted() && self.accessibility.permitted()
    }

    pub fn all_permitted(self) -> bool {
        OSPermission::ALL
            .iter()
            .all(|&permission| self.get(permission).permitted())
    }
}

/// macOS 27.3 changed how Screen Recording and Accessibility are granted
/// (issue #4410, measured on 27.3 beta 2, 26C5047e): `CGRequestScreenCaptureAccess`
/// and `AXIsProcessTrustedWithOptions` no longer prompt or add the app to the
/// System Settings list (tccd logs "does not allow prompting"), the
/// Accessibility list only takes assistive-technology apps, and its URL now
/// opens System & App Protection Override. Cursor position and mouse buttons
/// stay readable without any grant, so accessibility stops gating the app.
pub fn grants_are_settings_only() -> bool {
    #[cfg(target_os = "macos")]
    {
        static SETTINGS_ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SETTINGS_ONLY.get_or_init(|| {
            macos::product_version()
                .as_deref()
                .is_some_and(version_has_settings_only_grants)
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub(crate) fn version_has_settings_only_grants(version: &str) -> bool {
    let mut parts = version
        .trim()
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    let (Some(Some(major)), minor) = (parts.next(), parts.next()) else {
        return false;
    };
    let minor = minor.flatten().unwrap_or(0);
    (major, minor) >= (27, 3)
}

/// The grant that lets Cap read which keys are down while recording: from
/// macOS 27.3 Input Monitoring, which is added with + like Screen Recording;
/// before, Accessibility (measured on 27.3 beta 2: with Input Monitoring on,
/// `CGEventSourceKeyState` and a listen-only tap both see other apps' keys).
pub fn keystroke_permission() -> OSPermission {
    keystroke_permission_when(grants_are_settings_only())
}

fn keystroke_permission_when(settings_only: bool) -> OSPermission {
    if settings_only {
        OSPermission::InputMonitoring
    } else {
        OSPermission::Accessibility
    }
}

/// Whether one preflight sweep shows `permission` granted.
pub fn raw_granted(raw: &RawPermissions, permission: OSPermission) -> bool {
    match permission {
        OSPermission::ScreenRecording => raw.screen_granted,
        OSPermission::Accessibility => raw.accessibility_granted,
        OSPermission::InputMonitoring => raw.input_monitoring == MediaAuthorization::Authorized,
        OSPermission::Microphone => raw.microphone == MediaAuthorization::Authorized,
        OSPermission::Camera => raw.camera == MediaAuthorization::Authorized,
    }
}

/// Live check for the in-app help: granted, or not something this platform
/// asks for at all.
pub fn granted_now(permission: OSPermission) -> bool {
    match crate::permissions_ui::sweep_raw_preflight() {
        Some(raw) => raw_granted(&raw, permission),
        None => true,
    }
}

static KEYS_AT_LAUNCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Record whether keystrokes were allowed when this process started. Called
/// once at startup; later callers fall back to the first answer they see.
pub fn note_launch_grants() -> bool {
    *KEYS_AT_LAUNCH.get_or_init(|| granted_now(keystroke_permission()))
}

/// Keystrokes are being captured right now: granted, and (for Input
/// Monitoring, which macOS only applies to a new process) granted before
/// this launch.
pub fn keystrokes_live() -> bool {
    let permission = keystroke_permission();
    granted_now(permission) && (permission != OSPermission::InputMonitoring || note_launch_grants())
}

/// Granted, but waiting on a relaunch to take effect.
pub fn keystrokes_need_relaunch() -> bool {
    keystroke_permission() == OSPermission::InputMonitoring
        && !note_launch_grants()
        && granted_now(OSPermission::InputMonitoring)
}

/// Pure classification -- the whole status state machine, unit-tested below.
/// `None` is a platform that needs nothing.
pub fn classify(raw: Option<RawPermissions>, attempted: AttemptedFlags) -> OSPermissionsCheck {
    classify_when(raw, attempted, grants_are_settings_only())
}

/// Where grants are Settings-only an ungranted accessibility row is
/// `NotNeeded`, so it neither renders nor gates; a grant carried over from an
/// older macOS still shows as granted.
pub fn classify_when(
    raw: Option<RawPermissions>,
    attempted: AttemptedFlags,
    settings_only: bool,
) -> OSPermissionsCheck {
    let Some(raw) = raw else {
        return OSPermissionsCheck {
            screen_recording: OSPermissionStatus::NotNeeded,
            accessibility: OSPermissionStatus::NotNeeded,
            input_monitoring: OSPermissionStatus::NotNeeded,
            microphone: OSPermissionStatus::NotNeeded,
            camera: OSPermissionStatus::NotNeeded,
        };
    };
    let accessibility = if settings_only && !raw.accessibility_granted {
        OSPermissionStatus::NotNeeded
    } else {
        bool_status(raw.accessibility_granted, attempted.accessibility)
    };
    // Before 27.3 Accessibility already covers keystrokes, so Input
    // Monitoring only gets a row where Accessibility moved to Override.
    let input_monitoring = if settings_only {
        raw.input_monitoring.status()
    } else {
        OSPermissionStatus::NotNeeded
    };
    OSPermissionsCheck {
        screen_recording: bool_status(raw.screen_granted, attempted.screen),
        accessibility,
        input_monitoring,
        microphone: raw.microphone.status(),
        camera: raw.camera.status(),
    }
}

fn bool_status(granted: bool, attempted: bool) -> OSPermissionStatus {
    if granted {
        OSPermissionStatus::Granted
    } else if attempted {
        OSPermissionStatus::Denied
    } else {
        OSPermissionStatus::NotDetermined
    }
}

/// The live preflight sweep. Thread-safe (`main.rs` runs the startup gate off
/// the main thread on the strength of this), never prompts, ~30ms of XPC on
/// a cold TCC cache.
pub fn check_raw() -> Option<RawPermissions> {
    #[cfg(target_os = "macos")]
    {
        Some(macos::check_raw())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// [`check_raw`] without the ScreenCaptureKit confirmation of a screen
/// recording grant, for pollers that only need camera / microphone status or
/// watch for a grant to flip: it never queries `SCShareableContent`.
pub fn check_raw_preflight() -> Option<RawPermissions> {
    #[cfg(target_os = "macos")]
    {
        Some(macos::check_raw_preflight())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The startup / tray gate: screen recording + accessibility.
pub fn necessary_granted() -> bool {
    match check_raw() {
        Some(raw) => {
            raw.screen_granted
                && (raw.accessibility_granted || !OSPermission::Accessibility.required())
        }
        None => true,
    }
}

/// Show the system prompt. For screen recording and accessibility this only
/// ever works once per TCC reset -- callers own the "wait, then fall back to
/// System Settings" cycle (the onboarding window's verify task, mirroring
/// `request_permission` in the Tauri app). For camera / microphone the AV
/// request runs on its own thread and the system dialog outlives this call;
/// the caller's poll observes the answer.
pub fn request_permission(permission: OSPermission) {
    #[cfg(target_os = "macos")]
    macos::request(permission);
    #[cfg(not(target_os = "macos"))]
    let _ = permission;
}

#[cfg(any(target_os = "macos", test))]
type PendingMediaRequest =
    futures_util::future::Shared<futures_util::future::BoxFuture<'static, Result<bool, String>>>;

#[cfg(any(target_os = "macos", test))]
fn shared_media_request(
    slot: &std::sync::Mutex<Option<PendingMediaRequest>>,
    request: impl FnOnce() -> Result<PendingMediaRequest, String>,
) -> Result<PendingMediaRequest, String> {
    use futures_util::FutureExt as _;
    let mut slot = slot
        .lock()
        .map_err(|_| "Media permission request state is unavailable".to_string())?;
    if let Some(pending) = slot.as_ref()
        && pending.clone().now_or_never().is_none()
    {
        return Ok(pending.clone());
    }
    let pending = request()?;
    *slot = Some(pending.clone());
    Ok(pending)
}

#[cfg(any(target_os = "macos", test))]
async fn media_permission_result(
    permission: OSPermission,
    status: MediaAuthorization,
    request: impl std::future::Future<Output = Result<bool, String>>,
) -> Result<(), String> {
    match status {
        MediaAuthorization::Authorized => Ok(()),
        MediaAuthorization::NotDetermined if request.await? => Ok(()),
        MediaAuthorization::NotDetermined
        | MediaAuthorization::Denied
        | MediaAuthorization::Restricted => Err(permission.unavailable_message()),
    }
}

#[cfg(target_os = "macos")]
pub async fn ensure_capture_media_permission(permission: OSPermission) -> Result<(), String> {
    macos::ensure_capture_media_permission(permission).await
}

pub fn media_request_pending() -> bool {
    #[cfg(target_os = "macos")]
    return macos::media_request_pending();
    #[cfg(not(target_os = "macos"))]
    false
}

pub fn open_permission_settings(permission: OSPermission) {
    #[cfg(target_os = "macos")]
    {
        crate::platform::set_activation_policy(true);
        if let Err(error) = std::process::Command::new("open")
            .arg(permission.settings_url())
            .spawn()
        {
            tracing::warn!("opening permission settings failed: {error}");
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = permission;
}

/// Relaunch the app -- the Tauri onboarding offers this after sending the
/// user to System Settings, because a fresh screen-recording or accessibility
/// grant often only takes effect in a new process. The replacement must wait
/// for shutdown: Tauri otherwise sees this process alive and exits without
/// starting a replacement.
pub fn relaunch(cx: &mut gpui::App) {
    let Ok(exe) = std::env::current_exe() else {
        tracing::error!("relaunch: current_exe unavailable");
        return;
    };

    if let Err(error) = relaunch_executable(&exe, false, cx) {
        tracing::error!("relaunch failed to spawn: {error}");
    }
}

pub(crate) fn relaunch_executable(
    exe: &std::path::Path,
    background: bool,
    cx: &mut gpui::App,
) -> std::io::Result<()> {
    static REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    let mut command = relaunch_command(exe, std::process::id(), background);
    spawn_relaunch(&mut command, &REQUESTED, || {
        crate::menus::quit(crate::menus::QuitSource::Relaunch, cx)
    })
    .map(drop)
}

fn relaunch_command(exe: &std::path::Path, pid: u32, background: bool) -> std::process::Command {
    #[cfg(target_os = "macos")]
    let bundle = exe
        .ancestors()
        .find(|path| path.extension().is_some_and(|ext| ext == "app"));
    #[cfg(not(target_os = "macos"))]
    let bundle: Option<&std::path::Path> = None;

    let mut command = std::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; shift; exec "$@""#,
            "cap-relaunch",
        ])
        .arg(pid.to_string());
    if let Some(bundle) = bundle {
        command.args(["/usr/bin/open", "-n"]);
        if background {
            command.arg("-g");
        }
        command.arg(bundle);
        if background {
            command.arg("--args");
        }
    } else {
        command.arg(exe);
    }
    if background {
        command.arg(crate::updates::BACKGROUND_ARG);
    }
    command
}

fn spawn_relaunch(
    command: &mut std::process::Command,
    requested: &std::sync::atomic::AtomicBool,
    quit: impl FnOnce(),
) -> std::io::Result<Option<std::process::Child>> {
    use std::sync::atomic::Ordering;

    if requested.swap(true, Ordering::AcqRel) {
        return Ok(None);
    }
    match command.spawn() {
        Ok(child) => {
            quit();
            Ok(Some(child))
        }
        Err(error) => {
            requested.store(false, Ordering::Release);
            Err(error)
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod screen_capture;

#[cfg(target_os = "macos")]
pub(crate) mod macos {
    use super::{MediaAuthorization, OSPermission, RawPermissions};

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(
            options: core_foundation::dictionary::CFDictionaryRef,
        ) -> bool;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    /// `kIOHIDRequestTypeListenEvent`.
    const HID_LISTEN_EVENT: u32 = 1;
    /// `kIOHIDAccessTypeGranted` / `kIOHIDAccessTypeDenied`; anything else is
    /// `kIOHIDAccessTypeUnknown`.
    const HID_ACCESS_GRANTED: u32 = 0;
    const HID_ACCESS_DENIED: u32 = 1;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOHIDCheckAccess(request: u32) -> u32;
        fn IOHIDRequestAccess(request: u32) -> bool;
    }

    /// `IOHIDCheckAccess` keeps answering what it saw first for the life of
    /// the process, so a grant added with + mid-session never shows up there.
    /// Creating a listen-only key tap does see it live (measured on 27.3
    /// beta 2), so where macOS no longer prompts, that is the second check.
    /// Before 27.3 the tap would raise a prompt of its own, so it stays out.
    fn input_monitoring() -> MediaAuthorization {
        match unsafe { IOHIDCheckAccess(HID_LISTEN_EVENT) } {
            HID_ACCESS_GRANTED => MediaAuthorization::Authorized,
            _ if super::grants_are_settings_only() && key_tap_allowed() => {
                MediaAuthorization::Authorized
            }
            // From 27.3 there is no prompt to say no to: tccd records any
            // listen attempt, the tap above included, as a denial. Only an
            // older macOS can mean the user actually refused.
            HID_ACCESS_DENIED if !super::grants_are_settings_only() => MediaAuthorization::Denied,
            _ => MediaAuthorization::NotDetermined,
        }
    }

    type MachPort = *mut std::ffi::c_void;
    type TapCallback = unsafe extern "C" fn(
        *mut std::ffi::c_void,
        u32,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;

    /// `kCGSessionEventTap`, `kCGHeadInsertEventTap`, `kCGEventTapOptionListenOnly`.
    const SESSION_TAP: u32 = 1;
    const HEAD_INSERT: u32 = 0;
    const LISTEN_ONLY: u32 = 1;
    /// `CGEventMaskBit(kCGEventKeyDown)`.
    const KEY_DOWN_MASK: u64 = 1 << 10;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: TapCallback,
            user_info: *mut std::ffi::c_void,
        ) -> MachPort;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFMachPortInvalidate(port: MachPort);
        fn CFRelease(object: *const std::ffi::c_void);
    }

    unsafe extern "C" fn pass_through(
        _proxy: *mut std::ffi::c_void,
        _kind: u32,
        event: *mut std::ffi::c_void,
        _user_info: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void {
        event
    }

    /// Whether macOS would hand this process other apps' key presses right
    /// now. The tap is never added to a run loop, so it sees no events, and
    /// it is torn down before returning.
    fn key_tap_allowed() -> bool {
        let tap = unsafe {
            CGEventTapCreate(
                SESSION_TAP,
                HEAD_INSERT,
                LISTEN_ONLY,
                KEY_DOWN_MASK,
                pass_through,
                std::ptr::null_mut(),
            )
        };
        if tap.is_null() {
            return false;
        }
        unsafe {
            CFMachPortInvalidate(tap);
            CFRelease(tap);
        }
        true
    }

    /// Preflight-only, wrapped in an autoreleasepool: the poll runs this on
    /// gpui's background threads, which have no ambient NSAutoreleasePool,
    /// and AVFoundation's status query autoreleases temporaries (the same
    /// leak class `do_permissions_check` in the Tauri app plugs the same way).
    pub fn check_raw() -> RawPermissions {
        let raw = check_raw_preflight();
        RawPermissions {
            screen_granted: super::screen_capture::available(raw.screen_granted),
            ..raw
        }
    }

    /// `kern.osproductversion` reports the real version even to binaries
    /// that get a compatibility version from `NSProcessInfo`.
    pub fn product_version() -> Option<String> {
        let name = c"kern.osproductversion";
        let mut buffer = [0u8; 64];
        let mut length = buffer.len();
        let result = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 {
            return None;
        }
        let bytes = buffer.get(..length)?;
        let bytes = bytes.split(|&byte| byte == 0).next()?;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }

    pub fn check_raw_preflight() -> RawPermissions {
        objc2::rc::autoreleasepool(|_| RawPermissions {
            screen_granted: super::screen_capture::observe_preflight(unsafe {
                CGPreflightScreenCaptureAccess()
            }),
            accessibility_granted: unsafe { AXIsProcessTrusted() },
            input_monitoring: input_monitoring(),
            microphone: media_authorization(false),
            camera: media_authorization(true),
        })
    }

    pub fn request(permission: OSPermission) {
        match permission {
            // Main-thread, synchronous: the Tauri app routes both of these
            // through `run_on_main_thread`. The calls return immediately;
            // the TCC prompt itself is posted by the OS out of process.
            OSPermission::ScreenRecording => unsafe {
                let _ = CGRequestScreenCaptureAccess();
            },
            OSPermission::Accessibility => prompt_accessibility(),
            OSPermission::InputMonitoring => unsafe {
                let _ = IOHIDRequestAccess(HID_LISTEN_EVENT);
            },
            OSPermission::Microphone => request_media(false),
            OSPermission::Camera => request_media(true),
        }
    }

    fn prompt_accessibility() {
        use core_foundation::base::TCFType;
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::CFString;

        let prompt_key = CFString::new("AXTrustedCheckOptionPrompt");
        let prompt_value = CFBoolean::true_value();
        let options =
            CFDictionary::from_CFType_pairs(&[(prompt_key.as_CFType(), prompt_value.as_CFType())]);
        unsafe {
            AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
        }
    }

    fn media_authorization(camera: bool) -> MediaAuthorization {
        use cidre::av;

        let media = if camera {
            av::MediaType::video()
        } else {
            av::MediaType::audio()
        };
        match av::CaptureDevice::authorization_status_for_media_type(media) {
            Ok(av::AuthorizationStatus::Authorized) => MediaAuthorization::Authorized,
            Ok(av::AuthorizationStatus::NotDetermined) => MediaAuthorization::NotDetermined,
            Ok(av::AuthorizationStatus::Restricted) => MediaAuthorization::Restricted,
            Ok(av::AuthorizationStatus::Denied) => MediaAuthorization::Denied,
            Err(error) => {
                tracing::error!("querying AV permission status failed: {error}");
                MediaAuthorization::Denied
            }
        }
    }

    static CAMERA_REQUEST: std::sync::Mutex<Option<super::PendingMediaRequest>> =
        std::sync::Mutex::new(None);
    static MICROPHONE_REQUEST: std::sync::Mutex<Option<super::PendingMediaRequest>> =
        std::sync::Mutex::new(None);

    pub fn media_request_pending() -> bool {
        use futures_util::FutureExt as _;
        [&CAMERA_REQUEST, &MICROPHONE_REQUEST]
            .into_iter()
            .any(|slot| {
                slot.lock().is_ok_and(|slot| {
                    slot.as_ref()
                        .is_some_and(|pending| pending.clone().now_or_never().is_none())
                })
            })
    }

    fn shared_media_request(camera: bool) -> Result<super::PendingMediaRequest, String> {
        use futures_util::FutureExt as _;
        let slot = if camera {
            &CAMERA_REQUEST
        } else {
            &MICROPHONE_REQUEST
        };
        super::shared_media_request(slot, || {
            let answer = objc2::rc::autoreleasepool(|_| {
                use cidre::av;
                let media = if camera {
                    av::MediaType::video()
                } else {
                    av::MediaType::audio()
                };
                let (answer, mut completion) = cidre::blocks::comp1();
                av::CaptureDevice::request_access_for_media_type_ch(media, &mut completion)
                    .map_err(|error| format!("Could not request media access: {error}"))?;
                Ok::<_, String>(answer)
            })?;
            Ok(async move { Ok(answer.await) }.boxed().shared())
        })
    }

    pub async fn ensure_capture_media_permission(permission: OSPermission) -> Result<(), String> {
        let camera = match permission {
            OSPermission::Camera => true,
            OSPermission::Microphone => false,
            _ => {
                return Err("Only camera and microphone permissions can configure a device".into());
            }
        };
        let status = objc2::rc::autoreleasepool(|_| media_authorization(camera));
        super::media_permission_result(permission, status, async move {
            let granted = shared_media_request(camera)?.await?;
            Ok(granted
                && objc2::rc::autoreleasepool(|_| {
                    media_authorization(camera) == MediaAuthorization::Authorized
                }))
        })
        .await
    }

    fn request_media(camera: bool) {
        if let Err(error) = shared_media_request(camera) {
            tracing::error!("Media permission request failed: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_requests_quit_once_after_spawn_and_allows_retry_after_failure() {
        use std::{
            cell::Cell,
            sync::atomic::{AtomicBool, Ordering},
        };

        let requested = AtomicBool::new(false);
        let quits = Cell::new(0);
        assert!(
            spawn_relaunch(&mut std::process::Command::new(""), &requested, || {
                quits.set(quits.get() + 1);
            })
            .is_err()
        );
        assert!(!requested.load(Ordering::Acquire));
        assert_eq!(quits.get(), 0);

        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.arg("--list").stdout(std::process::Stdio::null());
        let mut child = spawn_relaunch(&mut command, &requested, || quits.set(quits.get() + 1))
            .unwrap()
            .unwrap();
        assert!(child.wait().unwrap().success());
        assert!(
            spawn_relaunch(&mut command, &requested, || quits.set(quits.get() + 1))
                .unwrap()
                .is_none()
        );
        assert_eq!(quits.get(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_relaunch_passes_the_bundle_as_a_literal_argument() {
        let bundle = std::path::Path::new("/Applications/Cap ' \" $ app.app");
        let executable = bundle.join("Contents/MacOS/cap-gpui");
        let command = relaunch_command(&executable, 123, false);
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(command.get_program(), "/bin/sh");
        assert_eq!(args[3], "123");
        assert_eq!(
            &args[4..],
            &["/usr/bin/open", "-n", bundle.to_str().unwrap()]
        );
        let quiet = relaunch_command(&executable, 123, true);
        assert_eq!(
            quiet.get_args().skip(4).collect::<Vec<_>>(),
            [
                "/usr/bin/open",
                "-n",
                "-g",
                bundle.to_str().unwrap(),
                "--args",
                crate::updates::BACKGROUND_ARG
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn relaunch_waits_for_the_previous_process_and_handles_literal_paths() {
        use std::os::unix::fs::PermissionsExt;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("cap-gpui-relaunch-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let executable = root.join("replacement ' \" $ program");
        let output = root.join("relaunched");
        std::fs::write(
            &executable,
            b"#!/bin/sh\nprintf relaunched > \"$CAP_GPUI_RELAUNCH_TEST_OUTPUT\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let mut previous = std::process::Command::new("/bin/sh")
            .args(["-c", "read -r line"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut replacement = relaunch_command(&executable, previous.id(), false)
            .env("CAP_GPUI_RELAUNCH_TEST_OUTPUT", &output)
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(replacement.try_wait().unwrap().is_none());
        assert!(!output.exists());
        drop(previous.stdin.take());
        previous.wait().unwrap();
        assert!(replacement.wait().unwrap().success());
        assert_eq!(std::fs::read(&output).unwrap(), b"relaunched");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn classify_test(raw: Option<RawPermissions>, attempted: AttemptedFlags) -> OSPermissionsCheck {
        classify_when(raw, attempted, false)
    }

    fn raw(
        screen: bool,
        ax: bool,
        mic: MediaAuthorization,
        camera: MediaAuthorization,
    ) -> Option<RawPermissions> {
        Some(RawPermissions {
            screen_granted: screen,
            accessibility_granted: ax,
            input_monitoring: MediaAuthorization::NotDetermined,
            microphone: mic,
            camera,
        })
    }

    #[test]
    fn permitted_matches_granted_states() {
        assert!(OSPermissionStatus::Granted.permitted());
        assert!(OSPermissionStatus::NotNeeded.permitted());
        assert!(!OSPermissionStatus::NotDetermined.permitted());
        assert!(!OSPermissionStatus::Denied.permitted());
    }

    #[test]
    fn platform_without_permissions_is_all_not_needed() {
        let check = classify_test(None, AttemptedFlags::default());
        for &permission in OSPermission::ALL {
            assert_eq!(check.get(permission), OSPermissionStatus::NotNeeded);
        }
        assert!(check.necessary_granted());
        assert!(check.all_permitted());
    }

    #[test]
    fn media_statuses_surface_distinctly() {
        // notDetermined must stay promptable -- never "Denied" -- regardless
        // of any attempted flag (the bug the old `initial` flag had).
        let check = classify_test(
            raw(
                true,
                true,
                MediaAuthorization::NotDetermined,
                MediaAuthorization::Restricted,
            ),
            AttemptedFlags {
                screen: true,
                accessibility: true,
            },
        );
        assert_eq!(check.microphone, OSPermissionStatus::NotDetermined);
        assert_eq!(check.camera, OSPermissionStatus::Denied);

        assert_eq!(
            MediaAuthorization::Authorized.status(),
            OSPermissionStatus::Granted
        );
        assert_eq!(
            MediaAuthorization::Denied.status(),
            OSPermissionStatus::Denied
        );
    }

    #[test]
    fn boolean_permissions_flip_to_denied_only_after_an_attempt() {
        let fresh = classify_test(
            raw(
                false,
                false,
                MediaAuthorization::NotDetermined,
                MediaAuthorization::NotDetermined,
            ),
            AttemptedFlags::default(),
        );
        assert_eq!(fresh.screen_recording, OSPermissionStatus::NotDetermined);
        assert_eq!(fresh.accessibility, OSPermissionStatus::NotDetermined);

        let attempted = classify_test(
            raw(
                false,
                false,
                MediaAuthorization::NotDetermined,
                MediaAuthorization::NotDetermined,
            ),
            AttemptedFlags {
                screen: true,
                accessibility: false,
            },
        );
        assert_eq!(attempted.screen_recording, OSPermissionStatus::Denied);
        assert_eq!(attempted.accessibility, OSPermissionStatus::NotDetermined);
    }

    #[test]
    fn granted_beats_attempted() {
        let check = classify_test(
            raw(
                true,
                true,
                MediaAuthorization::Authorized,
                MediaAuthorization::Authorized,
            ),
            AttemptedFlags {
                screen: true,
                accessibility: true,
            },
        );
        assert!(check.all_permitted());
        assert!(check.necessary_granted());
    }

    #[test]
    fn necessary_ignores_optional_permissions() {
        let check = classify_test(
            raw(
                true,
                true,
                MediaAuthorization::Denied,
                MediaAuthorization::NotDetermined,
            ),
            AttemptedFlags::default(),
        );
        assert!(check.necessary_granted());
        assert!(!check.all_permitted());
    }

    #[test]
    fn settings_only_grants_start_at_macos_27_3() {
        for version in ["27.3", "27.3.1", "27.4", "28.0", "28", " 27.3\n"] {
            assert!(version_has_settings_only_grants(version), "{version}");
        }
        for version in ["27.2.1", "27.2", "27", "26.4", "15.7.2", "", "beta"] {
            assert!(!version_has_settings_only_grants(version), "{version}");
        }
    }

    #[test]
    fn settings_only_grants_drop_accessibility_from_the_gate() {
        let ungranted = raw(
            true,
            false,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        );
        let check = classify_when(ungranted, AttemptedFlags::default(), true);
        assert_eq!(check.accessibility, OSPermissionStatus::NotNeeded);
        assert!(check.necessary_granted());

        let before = classify_when(ungranted, AttemptedFlags::default(), false);
        assert_eq!(before.accessibility, OSPermissionStatus::NotDetermined);
        assert!(!before.necessary_granted());

        let carried_over = raw(
            true,
            true,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        );
        assert_eq!(
            classify_when(carried_over, AttemptedFlags::default(), true).accessibility,
            OSPermissionStatus::Granted
        );

        let no_screen = raw(
            false,
            false,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        );
        assert!(!classify_when(no_screen, AttemptedFlags::default(), true).necessary_granted());

        assert!(!OSPermission::Accessibility.required_when(true));
        assert!(OSPermission::Accessibility.required_when(false));
        assert!(OSPermission::ScreenRecording.required_when(true));
    }

    #[test]
    fn input_monitoring_only_gets_a_row_where_grants_are_settings_only() {
        let mut ungranted = raw(
            true,
            false,
            MediaAuthorization::NotDetermined,
            MediaAuthorization::NotDetermined,
        );
        let before = classify_when(ungranted, AttemptedFlags::default(), false);
        assert_eq!(before.input_monitoring, OSPermissionStatus::NotNeeded);

        let after = classify_when(ungranted, AttemptedFlags::default(), true);
        assert_eq!(after.input_monitoring, OSPermissionStatus::NotDetermined);
        assert!(after.necessary_granted());
        assert!(!after.all_permitted());
        assert!(!OSPermission::InputMonitoring.required_when(true));

        for (authorization, status) in [
            (MediaAuthorization::Authorized, OSPermissionStatus::Granted),
            (MediaAuthorization::Denied, OSPermissionStatus::Denied),
        ] {
            if let Some(raw) = ungranted.as_mut() {
                raw.input_monitoring = authorization;
            }
            let check = classify_when(ungranted, AttemptedFlags::default(), true);
            assert_eq!(check.input_monitoring, status);
            assert_eq!(
                raw_granted(ungranted.as_ref().unwrap(), OSPermission::InputMonitoring),
                status == OSPermissionStatus::Granted
            );
        }
    }

    #[test]
    fn keystrokes_use_input_monitoring_only_from_macos_27_3() {
        assert_eq!(
            keystroke_permission_when(true),
            OSPermission::InputMonitoring
        );
        assert_eq!(
            keystroke_permission_when(false),
            OSPermission::Accessibility
        );
    }

    #[test]
    fn settings_urls_match_the_tauri_privacy_panes() {
        assert_eq!(
            OSPermission::InputMonitoring.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
        );
        assert_eq!(
            OSPermission::ScreenRecording.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        );
        assert_eq!(
            OSPermission::Accessibility.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
        assert_eq!(
            OSPermission::Microphone.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        );
        assert_eq!(
            OSPermission::Camera.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
        );
    }
}

#[cfg(test)]
mod capture_consent_tests {
    #[tokio::test]
    async fn grant_clicks_and_device_selection_share_one_pending_native_request() {
        use futures_util::FutureExt as _;
        let slot = std::sync::Mutex::new(None);
        let (send, receive) = tokio::sync::oneshot::channel();
        let grant_click = shared_media_request(&slot, || {
            Ok(
                async move { receive.await.map_err(|error| error.to_string()) }
                    .boxed()
                    .shared(),
            )
        })
        .unwrap();
        drop(grant_click);
        for _ in 0..100 {
            drop(
                shared_media_request(&slot, || panic!("A pending OS request must be shared"))
                    .unwrap(),
            );
        }
        let selection =
            shared_media_request(&slot, || panic!("Selection must join Grant request")).unwrap();
        send.send(true).unwrap();
        assert!(selection.await.unwrap());
        let fresh =
            shared_media_request(&slot, || Ok(async { Ok(false) }.boxed().shared())).unwrap();
        assert!(!fresh.await.unwrap());
    }

    #[tokio::test]
    async fn completed_unpolled_grant_is_not_reused_after_a_new_preflight() {
        use futures_util::FutureExt as _;
        let slot = std::sync::Mutex::new(None);
        let (send, receive) = tokio::sync::oneshot::channel();
        drop(
            shared_media_request(&slot, || {
                Ok(
                    async move { receive.await.map_err(|error| error.to_string()) }
                        .boxed()
                        .shared(),
                )
            })
            .unwrap(),
        );
        send.send(true).unwrap();
        let fresh =
            shared_media_request(&slot, || Ok(async { Ok(false) }.boxed().shared())).unwrap();
        assert!(!fresh.await.unwrap());
    }

    use super::*;

    #[tokio::test]
    async fn granted_or_denied_media_never_waits_for_a_new_prompt() {
        for permission in [OSPermission::Camera, OSPermission::Microphone] {
            for status in [
                MediaAuthorization::Authorized,
                MediaAuthorization::Denied,
                MediaAuthorization::Restricted,
            ] {
                let result = media_permission_result(permission, status, async {
                    panic!("Resolved authorization must not request consent again");
                })
                .await;
                assert_eq!(result.is_ok(), status == MediaAuthorization::Authorized);
                if let Err(error) = result {
                    assert!(error.contains(permission.label()));
                    assert!(error.contains("System Settings"));
                }
            }
        }
    }

    #[tokio::test]
    async fn undetermined_media_waits_for_the_actual_answer() {
        for permission in [OSPermission::Camera, OSPermission::Microphone] {
            let (send, receive) = tokio::sync::oneshot::channel();
            let wait =
                media_permission_result(permission, MediaAuthorization::NotDetermined, async {
                    receive.await.map_err(|error| error.to_string())
                });
            tokio::pin!(wait);
            assert!(futures_util::poll!(&mut wait).is_pending());
            send.send(true).unwrap();
            assert!(wait.await.is_ok());
            let denied =
                media_permission_result(permission, MediaAuthorization::NotDetermined, async {
                    Ok(false)
                })
                .await;
            assert!(denied.unwrap_err().contains(permission.label()));
        }
    }

    #[tokio::test]
    async fn request_failure_is_reported_without_claiming_authorization() {
        let result = media_permission_result(
            OSPermission::Camera,
            MediaAuthorization::NotDetermined,
            async { Err("native request failed".into()) },
        )
        .await;
        assert_eq!(result.unwrap_err(), "native request failed");
    }
}

#[cfg(test)]
mod entitlement_tests {
    // Release builds are signed with the hardened runtime, which refuses these
    // resources without the matching entitlement: the system never prompts and
    // the request reports denied, even though dev builds work.
    const PAIRS: &[(&str, &str)] = &[
        (
            "NSCameraUsageDescription",
            "com.apple.security.device.camera",
        ),
        (
            "NSMicrophoneUsageDescription",
            "com.apple.security.device.audio-input",
        ),
        (
            "NSCalendarsUsageDescription",
            "com.apple.security.personal-information.calendars",
        ),
        (
            "NSCalendarsFullAccessUsageDescription",
            "com.apple.security.personal-information.calendars",
        ),
        (
            "NSContactsUsageDescription",
            "com.apple.security.personal-information.addressbook",
        ),
        (
            "NSLocationUsageDescription",
            "com.apple.security.personal-information.location",
        ),
        (
            "NSPhotoLibraryUsageDescription",
            "com.apple.security.personal-information.photos-library",
        ),
        (
            "NSAppleEventsUsageDescription",
            "com.apple.security.automation.apple-events",
        ),
    ];

    fn enabled(plist: &str, key: &str) -> bool {
        let tag = format!("<key>{key}</key>");
        plist
            .split_once(&tag)
            .is_some_and(|(_, rest)| rest.trim_start().starts_with("<true/>"))
    }

    #[test]
    fn every_privacy_prompt_has_its_hardened_runtime_entitlement() {
        let info = include_str!("../Info.plist");
        let entitlements = include_str!("../packaging/macos/Entitlements.plist");
        let mut checked = 0;
        for (usage, entitlement) in PAIRS {
            if !info.contains(&format!("<key>{usage}</key>")) {
                continue;
            }
            checked += 1;
            assert!(
                enabled(entitlements, entitlement),
                "Info.plist asks for {usage} but packaging/macos/Entitlements.plist lacks {entitlement}"
            );
        }
        assert!(
            checked >= 3,
            "Info.plist privacy keys moved: {checked} checked"
        );
    }
}
