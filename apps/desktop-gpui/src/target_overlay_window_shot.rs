//! Screenshot mode's window picker: the window under the pointer gets a flat
//! blue tint, the pointer becomes a camera, the rest of the screen is left as
//! it is, and a click captures the window. Windows behind others and windows
//! of inactive apps are picked the same way.

use gpui::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, rgb,
};

use super::{AreaRect, OverlayWindow};
use crate::theme::Theme;

/// The tint follows the window's own corners.
const CORNER_RADIUS: f32 = if cfg!(target_os = "macos") {
    10.
} else if cfg!(target_os = "windows") {
    8.
} else {
    0.
};

/// The system accent blue.
const TINT: u32 = 0x007A_FF;
const TINT_ALPHA: f32 = 0.15;

/// Not visible, but enough for the overlay to take a click anywhere on its
/// display rather than let it fall through to the app below.
const CLICK_CATCHER_ALPHA: f32 = 0.004;

impl OverlayWindow {
    pub(super) fn render_window_shot_variant(
        &mut self,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let bounds = self
            .select
            .read(cx)
            .active_window()
            .filter(|window| window.display_id == self.display_id)
            .map(|window| window.bounds.scaled(1. / self.capture_scale));
        self.window_drawn.set(bounds);

        div()
            .id("window-shot-variant")
            .size_full()
            .relative()
            .bg(gpui::hsla(0., 0., 0., CLICK_CATCHER_ALPHA))
            // The overlay never becomes the key window, so gpui's cursor
            // rects do not apply; the camera is set on pointer movement.
            .on_mouse_move(|_, _, _| camera_cursor::set())
            .on_click(cx.listener(|this, _, _, cx| this.capture_hovered_window(cx)))
            .when_some(bounds, |variant, bounds| variant.child(highlight(bounds)))
            .into_any_element()
    }

    fn capture_hovered_window(&mut self, cx: &mut Context<Self>) {
        self.select.update(cx, |select, cx| {
            select.pin_hovered(cx);
        });
        let Some(target) = self.target(cx) else {
            return;
        };
        tracing::info!("window picked for a screenshot");
        crate::platform::reset_cursor();
        cx.defer(move |cx: &mut App| crate::screenshot::take_screenshot(target, cx));
    }
}

fn highlight(bounds: AreaRect) -> impl IntoElement {
    div()
        .absolute()
        .left(px(bounds.x))
        .top(px(bounds.y))
        .w(px(bounds.width))
        .h(px(bounds.height))
        .rounded(px(CORNER_RADIUS))
        .bg(Theme::with_alpha(rgb(TINT), TINT_ALPHA))
}

/// A small camera, dark ink inside a light outline like the drawing pen, so
/// it reads over any window.
#[cfg(target_os = "macos")]
mod camera_cursor {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;

    thread_local! {
        static CURSOR: std::cell::OnceCell<Option<Retained<AnyObject>>> =
            const { std::cell::OnceCell::new() };
    }

    const POINTS: u32 = 22;
    const SCALE: u32 = 2;
    const CAMERA: &str = r#"<path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z"/><circle cx="12" cy="13" r="3"/>"#;

    fn build() -> Option<Retained<AnyObject>> {
        use objc2::{class, msg_send};

        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke-linecap="round" stroke-linejoin="round"><g stroke="white" stroke-width="4.5">{CAMERA}</g><g stroke="black" stroke-width="1.75" fill="white">{CAMERA}</g></svg>"#
        );
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(POINTS * SCALE, POINTS * SCALE)?;
        let scale = (POINTS * SCALE) as f32 / 24.;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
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
            let half = size / 2.;
            let cursor: *mut AnyObject = msg_send![
                cursor,
                initWithImage: &*image,
                hotSpot: objc2_foundation::NSPoint::new(half, half),
            ];
            Retained::from_raw(cursor)
        }
    }

    /// Only re-registers the image when something else replaced it, the way
    /// the drawing pen does.
    pub fn set() {
        use objc2::{class, msg_send};
        CURSOR.with(|cursor| {
            let Some(cursor) = cursor.get_or_init(build) else {
                return;
            };
            let current: *mut AnyObject = unsafe { msg_send![class!(NSCursor), currentCursor] };
            if !std::ptr::eq(current.cast_const(), &**cursor) {
                let _: () = unsafe { msg_send![&**cursor, set] };
            }
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod camera_cursor {
    pub fn set() {}
}
