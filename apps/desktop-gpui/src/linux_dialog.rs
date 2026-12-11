//! Confirmations and alerts on Linux desktops without zenity.
//!
//! `rfd`'s portal backend shows every message dialog by running `zenity`, and
//! answers Cancel when it cannot. Most Arch, NixOS, Hyprland and Niri installs
//! have no zenity, so every confirmation (delete a recording, run the
//! diagnostic, discard a recording) silently said no and every alert (export
//! failed, sign in failed) never appeared.
//!
//! Without zenity, the dialog runs in a second copy of this binary started
//! with [`ARG`]: one small window showing the app's own prompt, whose answer is
//! the exit status. Callers keep the blocking, zenity-shaped API they already
//! use, and desktops that have zenity keep it.

use gpui::{
    App, AppContext as _, Bounds, Context, IntoElement, Render, Styled as _, Window, WindowBounds,
    WindowOptions, div, point, px, size,
};
use serde::{Deserialize, Serialize};

pub const ARG: &str = "--cap-linux-dialog";

const ACCEPTED: i32 = 0;
const DECLINED: i32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub title: String,
    pub message: String,
    pub accept: String,
    /// `None` for an alert with a single button.
    pub cancel: Option<String>,
    #[serde(default)]
    pub cancel_filled: bool,
}

pub fn zenity_available() -> bool {
    std::env::var_os("PATH").is_some_and(|path| zenity_on(&path))
}

fn zenity_on(path: &std::ffi::OsStr) -> bool {
    std::env::split_paths(path).any(|dir| {
        std::fs::metadata(dir.join("zenity"))
            .is_ok_and(|metadata| metadata.is_file() && is_executable(&metadata))
    })
}

fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

/// Shows `request` in a dialog process and blocks until it is answered.
/// `None` when the process could not run, so the caller can fall back.
pub fn show(request: &Request) -> Option<bool> {
    #[cfg(target_os = "linux")]
    let token = crate::single_instance::take_linux_activation_for_dialog().flatten();
    #[cfg(not(target_os = "linux"))]
    let token: Option<String> = None;
    let executable = std::env::current_exe().ok()?;
    let payload = serde_json::to_string(request).ok()?;
    let status = command(executable, payload, token.as_deref())
        .status()
        .map_err(|error| tracing::warn!(%error, "could not start the Cap dialog process"))
        .ok()?;
    match status.code() {
        Some(ACCEPTED) => Some(true),
        Some(DECLINED) => Some(false),
        _ => {
            tracing::warn!(%status, "the Cap dialog process ended without an answer");
            None
        }
    }
}

/// zenity runs from rfd with Cap's own environment, so it cannot be handed a
/// token. Taking the `activate_app` request still matters: the dialog was
/// what Cap meant to bring forward, so no window is raised behind it.
pub fn zenity_opens() {
    #[cfg(target_os = "linux")]
    let _ = crate::single_instance::take_linux_activation_for_dialog();
}

/// The dialog process. `activation` is a token for the compositor (a link's
/// launcher gave it to Cap): gpui activates the dialog's first window with
/// `XDG_ACTIVATION_TOKEN`, so it comes to the front where the desktop only
/// lets a new window take focus with a valid activation.
fn command(
    executable: std::path::PathBuf,
    payload: String,
    activation: Option<&str>,
) -> std::process::Command {
    let mut command = std::process::Command::new(executable);
    command
        .arg(ARG)
        .arg(payload)
        .stdin(std::process::Stdio::null());
    if let Some(token) = activation {
        command.env("XDG_ACTIVATION_TOKEN", token);
    }
    command
}

pub fn run_from_args() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(ARG) {
        return None;
    }
    let Some(request) = args
        .next()
        .and_then(|payload| serde_json::from_str::<Request>(&payload).ok())
    else {
        return Some(2);
    };
    let app = gpui_platform::application().with_assets(crate::assets::Assets);
    app.run(move |cx: &mut App| {
        if let Err(error) = crate::assets::Assets.load_fonts(cx) {
            eprintln!("Cap dialog: could not load fonts: {error:#}");
        }
        open(request, cx);
    });
    // The window was closed without an answer.
    Some(DECLINED)
}

const WIDTH: f32 = 460.;
const HEIGHT: f32 = 240.;

/// Tall enough for every line of the message, one wrapped line spare: the
/// URL prompt's question is its last line. One-line messages keep 240.
fn height(message: &str) -> f32 {
    HEIGHT.max(160. + 24. * (message.lines().count() + 1) as f32)
}

struct DialogWindow {
    theme: crate::theme::Theme,
}

impl Render for DialogWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(self.theme.gray_1)
    }
}

fn open(request: Request, cx: &mut App) {
    let title = request.title.clone();
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(height(&request.message))),
            })),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            app_id: Some(crate::app_windows::app_id().into()),
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                crate::theme::bind_window(window, cx);
                DialogWindow {
                    theme: crate::theme::Theme::for_window(window, cx, false),
                }
            })
        },
    );
    let Ok(handle) = opened else {
        std::process::exit(2);
    };
    let _ = handle.update(cx, move |_, window, cx| {
        let answer: std::pin::Pin<Box<dyn std::future::Future<Output = bool>>> =
            match &request.cancel {
                Some(cancel) if request.cancel_filled => {
                    Box::pin(crate::editor_modal::confirm_action_cancel_filled(
                        &request.title,
                        &request.message,
                        &request.accept,
                        cancel,
                        window,
                        cx,
                    ))
                }
                Some(cancel) => Box::pin(crate::editor_modal::confirm_action(
                    &request.title,
                    &request.message,
                    &request.accept,
                    cancel,
                    window,
                    cx,
                )),
                None => Box::pin(crate::editor_modal::informational_alert(
                    &request.title,
                    &request.message,
                    window,
                    cx,
                )),
            };
        window
            .spawn(cx, async move |_| {
                let accepted = answer.await;
                std::process::exit(if accepted { ACCEPTED } else { DECLINED });
            })
            .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_messages_get_a_taller_window() {
        assert_eq!(height("Delete this recording?"), HEIGHT);
        let prompt = "Another app asked Cap to run:\n\n“cap-desktop://screenshot/area”\n\nAllow other apps to control Cap and capture your screen?";
        assert!(height(prompt) >= 300.);
    }

    #[test]
    fn requests_round_trip_through_the_command_line() {
        let request = Request {
            title: "Run diagnostic?".into(),
            message: "Cap will \"take over\" your screen\nfor a while.".into(),
            accept: "Run Diagnostic".into(),
            cancel: Some("Cancel".into()),
            cancel_filled: true,
        };
        let payload = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&payload).unwrap(), request);
    }

    /// The token reaches the dialog process as gpui reads it; without one
    /// the process gets none, not an empty one.
    #[test]
    fn the_dialog_process_gets_the_activation_token() {
        let token_of = |command: &std::process::Command| {
            command
                .get_envs()
                .find(|(key, _)| *key == "XDG_ACTIVATION_TOKEN")
                .map(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
        };
        let with = command("cap-gpui".into(), "{}".into(), Some("launcher-token"));
        assert_eq!(token_of(&with), Some(Some("launcher-token".to_string())));
        let args: Vec<_> = with.get_args().collect();
        assert_eq!(args, [ARG, "{}"]);
        let without = command("cap-gpui".into(), "{}".into(), None);
        assert_eq!(token_of(&without), None);
    }

    #[test]
    fn zenity_lookup_follows_path_and_needs_an_executable() {
        let dir = tempfile::tempdir().unwrap();
        let zenity = dir.path().join("zenity");
        std::fs::write(&zenity, "#!/bin/sh\n").unwrap();
        let empty = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([empty.path(), dir.path()]).unwrap();
        let found = |mode: u32| {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&zenity, std::fs::Permissions::from_mode(mode)).unwrap();
            zenity_on(&path)
        };
        assert!(found(0o755));
        assert!(!found(0o644));
        assert!(!zenity_on(empty.path().as_os_str()));
    }
}
