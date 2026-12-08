//! The screenshot editor's eyedropper on Linux. The Screenshot portal's
//! PickColor lets a person pick a color anywhere on screen, as the color
//! sampler does on macOS. Where the desktop's portal has no PickColor, the
//! editor picks inside the screenshot instead.

use crate::platform::LinuxFileDialogParent;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PickedColor {
    Picked([u8; 3]),
    Cancelled,
    Unavailable(String),
}

pub(crate) fn pick_screen_color(window: &gpui::Window, cx: &gpui::App) -> gpui::Task<PickedColor> {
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
