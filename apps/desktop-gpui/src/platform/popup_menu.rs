use gpui::{App, Bounds, Pixels, Point, Window};

pub enum PopupAnchor {
    Trigger(Bounds<Pixels>),
    Point(Point<Pixels>),
}

#[cfg(target_os = "macos")]
#[path = "macos/popup_menu.rs"]
mod imp;

#[cfg(not(target_os = "macos"))]
mod imp {
    use gpui::{App, Pixels, Window};

    use super::PopupAnchor;

    pub fn show_select_popup(
        _window: &mut Window,
        _anchor: PopupAnchor,
        _items: &[crate::ui::MenuItem],
        _on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
        _cx: &mut App,
    ) -> bool {
        false
    }
}

pub fn show_select_popup(
    window: &mut Window,
    anchor: PopupAnchor,
    items: &[crate::ui::MenuItem],
    on_select: impl FnOnce(usize, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> bool {
    if items.is_empty() {
        return false;
    }
    imp::show_select_popup(window, anchor, items, on_select, cx)
}
