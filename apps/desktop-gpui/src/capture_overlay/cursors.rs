//! The screenshot picker's pointers: a thin 31 pt crosshair with a faint
//! disc at its centre while picking an area, and a small camera over the
//! window picker. The overlays are panels that never become the key window,
//! so gpui's cursor rects do not apply to them; the cursor is set on pointer
//! events instead, the way drawing on screen sets its pen.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerCursor {
    Crosshair,
    Camera,
}

/// The crosshair: hairlines 31 pt across, a light edge so it reads on dark
/// content, and a faint grey disc under the centre.
pub const CROSSHAIR_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32"><circle cx="16.5" cy="16.5" r="5.5" fill="#808080" fill-opacity="0.25"/><path d="M16.5 1v31M1 16.5h31" stroke="#ffffff" stroke-opacity="0.6" stroke-width="2.5"/><path d="M16.5 1v31M1 16.5h31" stroke="#000000" stroke-width="1"/></svg>"##;

/// The camera: Cap's line-icon style, dark with a light edge.
pub const CAMERA_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke-linecap="round" stroke-linejoin="round"><g stroke="#ffffff" stroke-width="4"><path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z"/><circle cx="12" cy="13" r="3"/></g><g stroke="#000000" stroke-width="1.75" fill="#ffffff"><path d="M14.5 4h-5L7 7H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-3l-2.5-3z"/><circle cx="12" cy="13" r="3"/></g></svg>"##;

impl PickerCursor {
    /// The art, its size in points, and its hot spot.
    pub fn spec(self) -> (&'static str, f64, (f64, f64)) {
        match self {
            Self::Crosshair => (CROSSHAIR_SVG, 32., (16., 16.)),
            Self::Camera => (CAMERA_SVG, 18., (9., 9.)),
        }
    }
}

thread_local! {
    static SHOWING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Show `cursor` now. Cheap when it is already showing.
pub fn set(cursor: PickerCursor) {
    #[cfg(target_os = "macos")]
    {
        mac::set(cursor);
        SHOWING.with(|showing| showing.set(true));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cursor;
}

/// Put the arrow back if a picker cursor is showing.
pub fn release() {
    if SHOWING.with(|showing| showing.replace(false)) {
        crate::platform::reset_cursor();
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    use super::PickerCursor;

    thread_local! {
        static CURSORS: RefCell<Vec<(PickerCursor, Option<Retained<AnyObject>>)>> =
            const { RefCell::new(Vec::new()) };
    }

    const SCALE: f32 = 2.;

    fn build(cursor: PickerCursor) -> Option<Retained<AnyObject>> {
        let (svg, points, hotspot) = cursor.spec();
        let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        let pixels = (points as f32 * SCALE).round() as u32;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(pixels, pixels)?;
        let scale = pixels as f32 / size.width().max(size.height());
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
            let _: () = msg_send![&*image, setSize: objc2_foundation::NSSize::new(points, points)];
            let cursor: *mut AnyObject = msg_send![class!(NSCursor), alloc];
            let cursor: *mut AnyObject = msg_send![
                cursor,
                initWithImage: &*image,
                hotSpot: objc2_foundation::NSPoint::new(hotspot.0, hotspot.1),
            ];
            Retained::from_raw(cursor)
        }
    }

    pub fn set(cursor: PickerCursor) {
        CURSORS.with(|cursors| {
            let mut cursors = cursors.borrow_mut();
            if !cursors.iter().any(|(kind, _)| *kind == cursor) {
                cursors.push((cursor, build(cursor)));
            }
            let Some(Some(native)) = cursors
                .iter()
                .find(|(kind, _)| *kind == cursor)
                .map(|(_, native)| native.clone())
            else {
                return;
            };
            let current: *mut AnyObject = unsafe { msg_send![class!(NSCursor), currentCursor] };
            if !std::ptr::eq(current.cast_const(), &*native) {
                let _: () = unsafe { msg_send![&*native, set] };
            }
        });
    }
}
