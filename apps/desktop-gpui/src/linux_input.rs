//! Letting the pointer through a window on Linux: an empty X11 input shape
//! (`platform::set_x11_click_through`), or on Wayland an empty input region
//! on the window's surface. What the window draws is unchanged either way.
//!
//! gpui owns the Wayland connection and its compositor global; an empty
//! region is made through a compositor bound once on a queue of our own on
//! that same connection. A region has no events, so that queue is never
//! dispatched again.

use std::cell::RefCell;

use gpui::Window;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry},
};

/// Lets the pointer through `window`, or gives it back its input. False where
/// the window takes the pointer as before.
pub fn set_click_through(window: &mut Window, click_through: bool) -> bool {
    if crate::platform::set_x11_click_through(window, click_through) {
        return true;
    }
    let Some(surface) = window.wayland_surface() else {
        tracing::info!("click-through: the window has neither an X11 window nor a Wayland surface");
        return false;
    };
    if click_through {
        let Some(region) = empty_region(&surface) else {
            tracing::info!("click-through: no Wayland region to set");
            return false;
        };
        surface.set_input_region(Some(&region));
        region.destroy();
    } else {
        surface.set_input_region(None);
    }
    // The region is applied with the surface's next commit, which the next
    // frame makes.
    window.refresh();
    tracing::info!(click_through, "click-through set on the Wayland surface");
    true
}

struct Regions {
    compositor: WlCompositor,
    queue: EventQueue<RegionState>,
}

thread_local! {
    static REGIONS: RefCell<Option<Regions>> = const { RefCell::new(None) };
}

fn empty_region(surface: &wayland_client::protocol::wl_surface::WlSurface) -> Option<WlRegion> {
    REGIONS.with(|regions| {
        let mut regions = regions.borrow_mut();
        if regions.is_none() {
            let connection = Connection::from_backend(surface.backend().upgrade()?);
            let (globals, queue) = registry_queue_init::<RegionState>(&connection)
                .inspect_err(|error| tracing::debug!(%error, "no Wayland registry for regions"))
                .ok()?;
            let compositor = globals
                .bind::<WlCompositor, _, _>(&queue.handle(), 1..=4, ())
                .inspect_err(|error| tracing::debug!(%error, "no Wayland compositor for regions"))
                .ok()?;
            *regions = Some(Regions { compositor, queue });
        }
        let regions = regions.as_ref()?;
        Some(
            regions
                .compositor
                .create_region(&regions.queue.handle(), ()),
        )
    })
}

struct RegionState;

impl Dispatch<WlRegistry, GlobalListContents> for RegionState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCompositor, ()> for RegionState {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: <WlCompositor as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegion, ()> for RegionState {
    fn event(
        _: &mut Self,
        _: &WlRegion,
        _: <WlRegion as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
