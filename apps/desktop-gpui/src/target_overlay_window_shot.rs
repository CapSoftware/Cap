use gpui::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, rgb,
};

use super::{AreaRect, OverlayWindow};
use crate::main_window::{Mode, TargetType};
use crate::theme::Theme;

const CORNER_RADIUS: f32 = if cfg!(target_os = "macos") {
    10.
} else if cfg!(target_os = "windows") {
    8.
} else {
    0.
};

// Fitted to the reference's sampled tint over its test page and over white
// (both within ΔE 0.9); its own tint is not a single-colour blend.
const TINT: u32 = 0x99D4FF;
const TINT_ALPHA: f32 = 0.46;

/// Not visible, but enough for the overlay to take a click anywhere on its
/// display rather than let it fall through to the app below.
const CLICK_CATCHER_ALPHA: f32 = 0.004;

impl OverlayWindow {
    pub(super) fn render_window_shot_variant(
        &mut self,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // Only the window under the pointer: a window the main window had
        // selected must not hold the highlight.
        let bounds = self
            .select
            .read(cx)
            .hovered_window
            .as_ref()
            .filter(|window| window.display_id == self.display_id)
            .map(|window| window.bounds.scaled(1. / self.capture_scale));
        self.window_drawn.set(bounds);
        pointer_hits::keep_fresh(cx);
        let display_id = self.display_id.clone();

        div()
            .id("window-shot-variant")
            .size_full()
            .relative()
            .bg(gpui::hsla(0., 0., 0., CLICK_CATCHER_ALPHA))
            // The overlay never becomes the key window, so gpui's cursor
            // rects do not apply; the camera is set on pointer movement.
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    camera_cursor::set();
                    pointer_hits::follow_pointer(&this.select, &display_id, event.position, cx);
                }),
            )
            .on_click(cx.listener(|this, _, _, cx| this.capture_hovered_window(cx)))
            .when_some(bounds, |variant, bounds| variant.child(highlight(bounds)))
            .into_any_element()
    }

    fn capture_hovered_window(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.select.read(cx).hovered_window.clone() else {
            return;
        };
        let target =
            cap_recording::sources::screen_capture::ScreenCaptureTarget::Window { id: window.id };
        tracing::info!("window picked for a screenshot");
        crate::platform::reset_cursor();
        cx.defer(move |cx: &mut App| crate::screenshot::take_screenshot(target, cx));
    }
}

/// Whether the window under the pointer comes from [`pointer_hits`] rather
/// than the picker's slower poll.
pub(super) fn pointer_led(mode: Option<TargetType>, recording_mode: Mode) -> bool {
    cfg!(target_os = "macos")
        && mode == Some(TargetType::Window)
        && recording_mode == Mode::Screenshot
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

/// The tint switches windows on the frame the pointer arrives: each move is
/// hit-tested against a snapshot of the on-screen windows, which a background
/// refresh keeps current for windows that move or open under a still pointer.
#[cfg(target_os = "macos")]
mod pointer_hits {
    use gpui::{App, Entity, Global, Pixels, Point};
    use scap_targets::DisplayId;

    use super::super::{HoveredWindow, TargetSelect};

    const REFRESH: std::time::Duration = std::time::Duration::from_millis(100);

    #[derive(Clone)]
    pub struct Hit {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        window: HoveredWindow,
    }

    impl Hit {
        fn contains(&self, x: f64, y: f64) -> bool {
            x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
        }
    }

    #[derive(Default)]
    struct Hits {
        windows: Vec<Hit>,
        refreshing: bool,
    }

    impl Global for Hits {}

    /// Front to back, the way `topmost_foreign_window_at_cursor` ranks them:
    /// normal levels only, never Cap's own windows, higher levels first.
    fn snapshot() -> Vec<Hit> {
        let own = std::process::id() as i32;
        let mut ranked: Vec<(i32, Hit)> = scap_targets::Window::list()
            .into_iter()
            .filter_map(|window| {
                let handle = window.raw_handle();
                let level = handle.level()?;
                if level > 5 || handle.owner_pid() == Some(own) {
                    return None;
                }
                let bounds = handle.logical_bounds()?;
                Some((
                    level,
                    Hit {
                        x: bounds.position().x(),
                        y: bounds.position().y(),
                        width: bounds.size().width(),
                        height: bounds.size().height(),
                        window: HoveredWindow::from_window(&window)?,
                    },
                ))
            })
            .collect();
        ranked.sort_by_key(|(level, _)| std::cmp::Reverse(*level));
        ranked.into_iter().map(|(_, hit)| hit).collect()
    }

    pub fn hit_at(windows: &[Hit], x: f64, y: f64) -> Option<HoveredWindow> {
        windows
            .iter()
            .find(|hit| hit.contains(x, y))
            .map(|hit| hit.window.clone())
    }

    fn apply(select: &Entity<TargetSelect>, hovered: Option<HoveredWindow>, cx: &mut App) {
        let changed = select.update(cx, |select, cx| {
            if select.hovered_window == hovered {
                return false;
            }
            select.hovered_window = hovered;
            cx.notify();
            true
        });
        if changed {
            crate::app_windows::refresh_target_overlays(cx);
        }
    }

    pub fn follow_pointer(
        select: &Entity<TargetSelect>,
        display: &DisplayId,
        position: Point<Pixels>,
        cx: &mut App,
    ) {
        let Some(origin) = scap_targets::Display::from_id(display)
            .and_then(|display| display.raw_handle().logical_bounds())
        else {
            return;
        };
        let x = origin.position().x() + f64::from(f32::from(position.x));
        let y = origin.position().y() + f64::from(f32::from(position.y));
        let Some(hits) = cx.try_global::<Hits>() else {
            return;
        };
        let hovered = hit_at(&hits.windows, x, y);
        apply(select, hovered, cx);
    }

    fn cursor() -> Option<(f64, f64)> {
        #[repr(C)]
        struct CGPoint {
            x: f64,
            y: f64,
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventCreate(source: *const std::ffi::c_void) -> *mut std::ffi::c_void;
            fn CGEventGetLocation(event: *mut std::ffi::c_void) -> CGPoint;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFRelease(object: *const std::ffi::c_void);
        }
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let point = CGEventGetLocation(event);
            CFRelease(event);
            Some((point.x, point.y))
        }
    }

    pub fn keep_fresh(cx: &mut App) {
        let hits = cx.default_global::<Hits>();
        if hits.refreshing {
            return;
        }
        hits.refreshing = true;
        let select = TargetSelect::global(cx);
        cx.spawn(async move |cx| {
            loop {
                let open = cx.update(|cx| {
                    let select = select.read(cx);
                    super::pointer_led(select.mode, select.recording_mode)
                });
                if !open {
                    break;
                }
                let (windows, at) = cx
                    .background_executor()
                    .spawn(async { (snapshot(), cursor()) })
                    .await;
                cx.update(|cx| {
                    let hovered = at.and_then(|(x, y)| hit_at(&windows, x, y));
                    cx.default_global::<Hits>().windows = windows;
                    apply(&select, hovered, cx);
                });
                cx.background_executor().timer(REFRESH).await;
            }
            cx.update(|cx| {
                let hits = cx.default_global::<Hits>();
                hits.refreshing = false;
                hits.windows.clear();
            });
        })
        .detach();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn hit(x: f64, y: f64, width: f64, height: f64, name: &str) -> Hit {
            Hit {
                x,
                y,
                width,
                height,
                window: HoveredWindow {
                    id: "1".parse().unwrap(),
                    app_name: name.into(),
                    display_id: scap_targets::Display::primary().id(),
                    bounds: super::super::super::AreaRect {
                        x: 0.,
                        y: 0.,
                        width: 1.,
                        height: 1.,
                    },
                },
            }
        }

        #[test]
        fn the_frontmost_window_under_the_pointer_wins() {
            let windows = vec![
                hit(100., 100., 200., 200., "front"),
                hit(0., 0., 1000., 1000., "back"),
            ];
            let name = |x, y| hit_at(&windows, x, y).map(|window| window.app_name);
            assert_eq!(name(150., 150.).as_deref(), Some("front"));
            assert_eq!(name(50., 50.).as_deref(), Some("back"));
            assert_eq!(name(300., 150.).as_deref(), Some("back"));
            assert_eq!(name(1000., 10.), None);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod pointer_hits {
    use gpui::{App, Entity, Pixels, Point};
    use scap_targets::DisplayId;

    use super::super::TargetSelect;

    pub fn keep_fresh(_cx: &mut App) {}

    pub fn follow_pointer(
        _select: &Entity<TargetSelect>,
        _display: &DisplayId,
        _position: Point<Pixels>,
        _cx: &mut App,
    ) {
    }
}
