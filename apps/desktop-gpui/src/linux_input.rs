//! Letting the pointer through a window on Linux: an empty X11 input shape
//! (`platform::set_x11_click_through`), or on Wayland an empty input region
//! on the window's surface. What the window draws is unchanged either way.

use gpui::{AppContext as _, Window};

/// Lets the pointer through `window`, or gives it back its input. False where
/// the window takes the pointer as before.
pub fn set_click_through(window: &mut Window, click_through: bool) -> bool {
    if crate::platform::set_x11_click_through(window, click_through) {
        return true;
    }
    if window.wayland_surface().is_none() {
        tracing::info!("click-through: the window has neither an X11 window nor a Wayland surface");
        return false;
    }
    // gpui commits the region at once, so the very next click goes through.
    // One pixel in the corner rather than none: an empty region is not read
    // as "no input" everywhere.
    let corner = [gpui::Bounds {
        origin: gpui::point(gpui::px(0.), gpui::px(0.)),
        size: gpui::size(gpui::px(1.), gpui::px(1.)),
    }];
    window.set_input_region(click_through.then_some(&corner[..]));
    tracing::info!(click_through, "click-through set on the Wayland surface");
    true
}

/// Wayland: has the compositor look again at what is under the pointer.
/// GNOME keeps sending the pointer to the window it last found there for as
/// long as the pointer stays inside the area that lookup covered, and a new
/// input region does not start a new lookup; a window opening does. A
/// one-pixel transparent popup over `parent`, closed after its first frames,
/// is that window. For a mapped window whose input region just changed under
/// the pointer.
pub fn look_again_under_pointer(parent: gpui::AnyWindowHandle, cx: &mut gpui::App) {
    struct Nothing;
    impl gpui::Render for Nothing {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    let pixel = gpui::size(gpui::px(1.), gpui::px(1.));
    let opened = cx.open_window(
        gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::point(gpui::px(0.), gpui::px(0.)),
                size: pixel,
            })),
            app_id: Some(crate::app_windows::app_id().into()),
            titlebar: None,
            kind: gpui::WindowKind::AnchoredPopup(gpui::popup::PopupOptions {
                parent,
                anchor_rect: gpui::Bounds {
                    origin: gpui::point(gpui::px(0.), gpui::px(0.)),
                    size: pixel,
                },
                anchor: gpui::popup::PopupAnchor::TopLeft,
                gravity: gpui::popup::PopupGravity::BottomRight,
                constraint_adjustment: gpui::popup::PopupConstraintAdjustment::empty(),
                offset: gpui::point(gpui::px(0.), gpui::px(0.)),
                grab: false,
            }),
            focus: false,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |_, cx| cx.new(|_| Nothing),
    );
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) => {
            tracing::info!("the pointer lookup popup did not open: {error:#}");
            return;
        }
    };
    handle
        .update(cx, |_, window, _| {
            set_click_through(window, true);
            // Mapped once it has drawn; closed once the compositor has shown
            // that frame.
            window.on_next_frame(|window, _| {
                window.on_next_frame(|window, _| window.remove_window());
            });
        })
        .ok();
    tracing::info!("asked the compositor to look again under the pointer");
}
