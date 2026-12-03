//! Freeze screen on macOS: the frozen still in a window of its own, under
//! the picker. Drawn inside the picker, everything translucent on top of it
//! (the selection wash, the dims, the size pill) was blended with the still
//! before the system's colour conversion, and read darker than the same
//! thing over the live screen. In its own window the system blends the
//! picker over the still exactly as it does over the live screen.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, IntoElement, ParentElement as _, Render, RenderImage,
    Styled as _, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    div,
};

/// Whether the still goes in its own window (macOS) or is drawn inside the
/// picker (elsewhere).
pub const SEPARATE: bool = cfg!(target_os = "macos");

pub struct StillWindow {
    image: Arc<RenderImage>,
}

impl Render for StillWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(super::frozen_layer(self.image.clone()))
    }
}

/// One still window per frozen display, at the picker's level and ordered
/// just under it. They take no clicks: the picker above gets every one.
pub fn open(cx: &mut App) {
    if !SEPARATE {
        return;
    }
    let frozen: Vec<(String, Arc<RenderImage>)> = super::state(cx)
        .frozen
        .iter()
        .map(|(id, image)| (id.clone(), image.clone()))
        .collect();
    for display in scap_targets::Display::list() {
        let key = display.id().to_string();
        let Some((_, image)) = frozen.iter().find(|(id, _)| *id == key) else {
            continue;
        };
        let Some((bounds, (x, y, width, height))) =
            crate::app_windows::overlay_placement(&display, cx)
        else {
            continue;
        };
        let image = image.clone();
        let handle = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            },
            move |_, cx| cx.new(|_| StillWindow { image }),
        );
        let handle = match handle {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!("frozen still window failed to open: {error:#}");
                continue;
            }
        };
        super::state(cx).stills.push(handle);
        let native = handle
            .update(cx, |_, window, _| crate::platform::native_window(window))
            .ok()
            .flatten();
        // Placed from a fresh runloop turn, like the picker, and before it:
        // the picker opens next and is ordered in front of this.
        cx.spawn(async move |cx| {
            let open = cx.update(|cx| super::state(cx).stills.contains(&handle));
            if let (true, Some(native)) = (open, &native) {
                crate::platform::place_overlay_panel(
                    native,
                    x,
                    y,
                    width,
                    height,
                    crate::platform::target_overlay_level(),
                );
                crate::platform::set_window_click_through(native, true);
            }
        })
        .detach();
    }
}

pub fn close(cx: &mut App) {
    if !cx.has_global::<super::CaptureState>() {
        return;
    }
    for handle in std::mem::take(&mut super::state(cx).stills) {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}
