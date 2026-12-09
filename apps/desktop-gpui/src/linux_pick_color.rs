use crate::platform::LinuxFileDialogParent;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PickedColor {
    Picked([u8; 3]),
    Cancelled,
    Unavailable(String),
}

#[derive(Debug, Default)]
pub(crate) struct EyedropperRequests(u64);

impl EyedropperRequests {
    pub(crate) fn start(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(1);
        self.0
    }

    pub(crate) fn invalidate(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }

    pub(crate) fn is_current(&self, request: u64) -> bool {
        self.0 == request
    }
}

#[derive(Debug, Default)]
struct Session {
    wayland: bool,
    current_desktop: String,
    hyprland: bool,
    hyprpicker: bool,
}

impl Session {
    fn read(window: &gpui::Window) -> Self {
        let current_desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let hyprland = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            || current_desktop
                .split(':')
                .any(|desktop| desktop.eq_ignore_ascii_case("Hyprland"));
        Self {
            wayland: window.wayland_surface().is_some(),
            current_desktop,
            hyprland,
            hyprpicker: hyprland && on_path("hyprpicker"),
        }
    }
}

// Only desktops whose PickColor was checked to return the exact pixel. Without
// hyprpicker, xdg-desktop-portal-hyprland samples through `slurp -p` while
// slurp's overlay is still fading out, which tints the colour; any desktop not
// listed keeps the in-canvas pick rather than risk a wrong colour.
fn portal_picks_exact_colors(session: &Session) -> bool {
    if !session.wayland {
        return false;
    }
    if session.hyprland {
        return session.hyprpicker;
    }
    session
        .current_desktop
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("GNOME") || desktop.eq_ignore_ascii_case("KDE"))
}

fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join(program))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

pub(crate) fn pick_screen_color(window: &gpui::Window, cx: &gpui::App) -> gpui::Task<PickedColor> {
    let session = Session::read(window);
    if !portal_picks_exact_colors(&session) {
        return gpui::Task::ready(PickedColor::Unavailable(format!(
            "no exact desktop color picker here ({session:?})"
        )));
    }
    let parent = LinuxFileDialogParent::from_window(window);
    let pick = gpui_tokio::Tokio::spawn(cx, async move {
        let identifier = match parent {
            Some(parent) => parent.identifier().await,
            None => None,
        };
        let request = ashpd::desktop::Color::pick()
            .identifier(identifier)
            .send()
            .await;
        picked_color(request.and_then(|request| request.response()))
    });
    cx.background_executor().spawn(async move {
        pick.await
            .unwrap_or_else(|error| PickedColor::Unavailable(error.to_string()))
    })
}

fn picked_color(result: Result<ashpd::desktop::Color, ashpd::Error>) -> PickedColor {
    match result {
        Ok(color) => PickedColor::Picked(rgb(color.red(), color.green(), color.blue())),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled))
        | Err(ashpd::Error::Portal(ashpd::PortalError::Cancelled(_))) => PickedColor::Cancelled,
        Err(error) => PickedColor::Unavailable(error.to_string()),
    }
}

fn rgb(red: f64, green: f64, blue: f64) -> [u8; 3] {
    [red, green, blue].map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_color_becomes_8_bit_rgb() {
        let color = ashpd::desktop::Color::new(1., 0.5, 0.);
        assert_eq!(picked_color(Ok(color)), PickedColor::Picked([255, 128, 0]));
    }

    #[test]
    fn out_of_range_channels_are_clamped() {
        assert_eq!(rgb(-0.2, 1.4, f64::NAN), [0, 255, 0]);
    }

    #[test]
    fn cancelling_the_desktop_picker_is_not_a_failure() {
        assert_eq!(
            picked_color(Err(ashpd::Error::Response(
                ashpd::desktop::ResponseError::Cancelled
            ))),
            PickedColor::Cancelled
        );
        assert_eq!(
            picked_color(Err(ashpd::Error::Portal(ashpd::PortalError::Cancelled(
                String::new()
            )))),
            PickedColor::Cancelled
        );
    }

    fn session(desktop: &str, hyprland: bool, hyprpicker: bool) -> Session {
        Session {
            wayland: true,
            current_desktop: desktop.into(),
            hyprland,
            hyprpicker,
        }
    }

    #[test]
    fn gnome_and_kde_use_the_desktop_picker() {
        for desktop in ["GNOME", "ubuntu:GNOME", "KDE"] {
            assert!(portal_picks_exact_colors(&session(desktop, false, false)), "{desktop}");
        }
    }

    #[test]
    fn hyprland_uses_the_desktop_picker_only_with_hyprpicker() {
        assert!(!portal_picks_exact_colors(&session("Hyprland", true, false)));
        assert!(portal_picks_exact_colors(&session("Hyprland", true, true)));
    }

    #[test]
    fn other_desktops_and_x11_pick_inside_the_screenshot() {
        for desktop in ["sway", "niri", "COSMIC", "XFCE", ""] {
            assert!(!portal_picks_exact_colors(&session(desktop, false, false)), "{desktop}");
        }
        let x11 = Session {
            wayland: false,
            ..session("GNOME", false, false)
        };
        assert!(!portal_picks_exact_colors(&x11));
    }

    #[test]
    fn only_the_latest_eyedropper_request_is_current() {
        let mut requests = EyedropperRequests::default();
        let first = requests.start();
        assert!(requests.is_current(first));
        let second = requests.start();
        assert!(!requests.is_current(first));
        assert!(requests.is_current(second));
        requests.invalidate();
        assert!(!requests.is_current(second));
    }

    #[test]
    fn a_portal_without_pick_color_falls_back() {
        for error in [
            ashpd::Error::Response(ashpd::desktop::ResponseError::Other),
            ashpd::Error::Portal(ashpd::PortalError::NotFound("PickColor".into())),
            ashpd::Error::NoResponse,
        ] {
            assert!(matches!(
                picked_color(Err(error)),
                PickedColor::Unavailable(_)
            ));
        }
    }
}
