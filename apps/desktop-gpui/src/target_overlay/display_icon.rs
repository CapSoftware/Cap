use gpui::{Context, Styled, img, px};
use scap_targets::Display;
use std::cell::OnceCell;

use super::OverlayWindow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Monitor,
    Wide,
    Portrait,
    Laptop,
}

impl Shape {
    fn for_screen(laptop: bool, width: f32, height: f32) -> Self {
        if laptop {
            Self::Laptop
        } else if width <= 0. || height <= 0. {
            Self::Monitor
        } else if width < height {
            Self::Portrait
        } else if width >= height * 2.1 {
            Self::Wide
        } else {
            Self::Monitor
        }
    }

    fn asset(self) -> (&'static str, f32, f32) {
        match self {
            Self::Monitor => ("icons/display-monitor.svg", 78., 58.),
            Self::Wide => ("icons/display-wide.svg", 98., 48.),
            Self::Portrait => ("icons/display-portrait.svg", 40., 66.),
            Self::Laptop => ("icons/display-laptop.svg", 88., 55.),
        }
    }
}

fn laptop_panel(display: &Display) -> bool {
    #[cfg(target_os = "macos")]
    {
        display.raw_handle().inner().is_builtin()
            && (crate::platform::macos_lid_closed().is_some() || display.notch().is_some())
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        display.raw_handle().is_internal_panel()
    }
}

pub(super) struct DisplayIcon {
    screen: Display,
    laptop: OnceCell<bool>,
}

impl DisplayIcon {
    pub(super) fn new(screen: Display) -> Self {
        Self {
            screen,
            laptop: OnceCell::new(),
        }
    }

    fn shape(&self, (w, h): (f32, f32)) -> Shape {
        let laptop = *self.laptop.get_or_init(|| laptop_panel(&self.screen));
        Shape::for_screen(laptop, w, h)
    }

    pub(super) fn prepare(&self, size: (f32, f32), cx: &mut Context<OverlayWindow>) {
        let (icon, _, _) = self.shape(size).asset();
        let resource = gpui::Resource::Embedded(icon.into());
        if cx
            .peek_asset::<gpui::ImgResourceLoader>(&resource)
            .is_some()
        {
            return;
        }
        let (task, _) = cx.fetch_asset::<gpui::ImgResourceLoader>(&resource);
        cx.spawn(async move |view, cx| {
            if task.await.is_ok() {
                let _ = view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    pub(super) fn image(&self, size: (f32, f32)) -> gpui::Img {
        let (icon, width, height) = self.shape(size).asset();
        img(icon).w(px(width)).h(px(height)).flex_shrink_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_screen_determines_the_display_icon() {
        assert_eq!(Shape::for_screen(true, 1512., 982.), Shape::Laptop);
        assert_eq!(Shape::for_screen(false, 1512., 982.), Shape::Monitor);
        assert_eq!(Shape::for_screen(false, 5120., 2880.), Shape::Monitor);
        assert_eq!(Shape::for_screen(false, 3440., 1440.), Shape::Wide);
        assert_eq!(Shape::for_screen(false, 5120., 1440.), Shape::Wide);
        assert_eq!(Shape::for_screen(false, 1080., 1920.), Shape::Portrait);
        assert_eq!(Shape::for_screen(false, 0., 1080.), Shape::Monitor);
    }
}
