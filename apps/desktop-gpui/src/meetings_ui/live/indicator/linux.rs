//! Linux: the indicator places, moves and hides itself the way the macOS
//! panel does, where the desktop lets an app do that. On X11 it is an
//! override-redirect popup no window manager moves, so Cap moves it; on
//! desktops with layer shell (KDE, wlroots) it is an overlay placed by its
//! margins. GNOME has neither layer shell nor client placement: there it
//! stays a normal window the desktop places and moves, and only the hiding
//! while Cap is in front is Cap's.

use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Pixels, Task, Window, WindowHandle,
    WindowId, WindowKind, px, size,
};

use super::Indicator;
use super::model::{self, Rect};
use super::native;

/// When focus moves between two of Cap's windows, one loses it a moment
/// before the other gains it: look once it has landed.
const FOCUS_SETTLES: Duration = Duration::from_millis(60);
const FRAME: Duration = Duration::from_millis(16);
const SETTLE: Duration = Duration::from_millis(240);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Place {
    /// GNOME: a normal window the desktop places, moves and stacks.
    #[default]
    Window,
    /// X11: an override-redirect popup that Cap moves itself.
    X11,
    /// A layer-shell overlay, placed by its margins from the top-left corner
    /// of its display (global points; a Wayland window cannot ask).
    Layer { display: (f64, f64) },
}

#[derive(Default)]
pub(super) struct State {
    pub(super) place: Place,
    handle: Option<WindowHandle<Indicator>>,
    /// Where the window is, in global points (X11 and layer shell).
    frame: Rect,
    scale: f64,
    glide: Option<Task<()>>,
    /// One listener per other Cap window; they end with the indicator.
    watchers: Vec<(WindowId, Entity<Watcher>)>,
    check: Option<Task<()>>,
    tour: bool,
    hidden: bool,
    /// The fade under way: when it started, from and to which opacity.
    fade: Option<(Instant, f32, f32, Duration)>,
    unmap: Option<Task<()>>,
}

/// Owns one window's focus listener for the indicator.
pub(super) struct Watcher;

/// The overlay's window: a layer-shell surface at `frame` on `display`,
/// measured from the display's own edge, not from below its bars.
pub(super) fn layer_kind(frame: Rect, display: Rect) -> WindowKind {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    WindowKind::LayerShell(LayerShellOptions {
        namespace: "cap-meeting-indicator".into(),
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::LEFT,
        exclusive_zone: Some(px(-1.)),
        margin: Some((
            px((frame.y - display.y).round() as f32),
            px(0.),
            px(0.),
            px((frame.x - display.x).round() as f32),
        )),
        keyboard_interactivity: KeyboardInteractivity::None,
        ..Default::default()
    })
}

/// Hidden while another of Cap's windows is the active one, as the macOS
/// panel is while Cap is the active app. The indicator itself never counts.
pub(super) fn hides_for<W: PartialEq>(active: Option<W>, own: W, tour: bool) -> bool {
    !tour && active.is_some_and(|active| active != own)
}

/// A wide indicator narrows to the pill under the pointer on the first move,
/// as the macOS panel does, and later moves follow from that pill.
pub(super) fn dragged_frame(start: Rect, from: (f64, f64), to: (f64, f64), expanded: bool) -> Rect {
    let mut frame = start.offset(to.0 - from.0, to.1 - from.1);
    if expanded {
        frame.w = model::INDICATOR_WIDTH;
        frame.x = to.0 - frame.w / 2.;
    }
    frame
}

/// One drag move: where the indicator goes, and the grab later moves start
/// from (the narrowed pill once a wide one narrowed).
pub(super) fn drag_step(
    grab: (Rect, (f64, f64)),
    to: (f64, f64),
    expanded: bool,
) -> (Rect, (Rect, (f64, f64))) {
    let target = dragged_frame(grab.0, grab.1, to, expanded);
    let grab = if expanded { (target, to) } else { grab };
    (target, grab)
}

/// The display a layer-shell indicator was dropped on, when that is not the
/// one its surface lives on. None on X11 (one window crosses displays) and
/// for a drop that lands off every display.
pub(super) fn other_display(
    dismissed: bool,
    place: Place,
    own: Option<&str>,
    frame: Rect,
    screens: &[native::Screen],
) -> Option<native::Screen> {
    // A dismissed indicator (the x) is on its way out: reopening it would
    // drop the hiding that turns the setting off.
    if dismissed || !matches!(place, Place::Layer { .. }) {
        return None;
    }
    let (x, y) = frame.center();
    screens
        .iter()
        .find(|screen| screen.frame.contains(x, y))
        .filter(|screen| Some(screen.id.as_str()) != own)
        .cloned()
}

pub(super) fn glide_at(from: Rect, to: Rect, t: f64) -> Rect {
    let t = t.clamp(0., 1.);
    let eased = 1. - (1. - t).powi(3);
    let mix = |a: f64, b: f64| a + (b - a) * eased;
    Rect::new(
        mix(from.x, to.x),
        mix(from.y, to.y),
        mix(from.w, to.w),
        mix(from.h, to.h),
    )
}

pub(super) fn fade_at(fade: Option<(Instant, f32, f32, Duration)>, now: Instant) -> (f32, bool) {
    let Some((start, from, to, duration)) = fade else {
        return (1., false);
    };
    let t = if duration.is_zero() {
        1.
    } else {
        (now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32()).min(1.)
    };
    (from + (to - from) * t, t < 1.)
}

/// Debug tours keep the indicator up whatever is active, as on macOS, unless
/// the tour asks to see it hide.
fn tour_keeps_it_up() -> bool {
    #[cfg(debug_assertions)]
    {
        super::super::debug_tour() && std::env::var_os("CAP_GPUI_MEETING_UI_HIDES").is_none()
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

fn display_of(screen: &native::Screen, cx: &App) -> Option<gpui::DisplayId> {
    cx.displays()
        .into_iter()
        .find(|display| format!("{:?}", display.id()) == screen.id)
        .map(|display| display.id())
}

/// Wayland with layer shell: the indicator as an overlay on its display.
/// None where there is no layer shell (GNOME), or on X11.
pub(super) fn open_layer(
    frame: Rect,
    screen: Option<&native::Screen>,
    build: impl FnOnce(&mut Window, &mut Context<Indicator>) -> Indicator + 'static,
    cx: &mut App,
) -> Option<(WindowHandle<Indicator>, (f64, f64))> {
    if !cap_recording::screenshot::uses_wayland_portal() {
        return None;
    }
    let screen = screen?;
    let options = gpui::WindowOptions {
        app_id: Some(crate::app_windows::app_id().into()),
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
            origin: gpui::point(px(frame.x as f32), px(frame.y as f32)),
            size: size(px(frame.w as f32), px(frame.h as f32)),
        })),
        display_id: display_of(screen, cx),
        titlebar: None,
        kind: layer_kind(frame, screen.frame),
        focus: false,
        show: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        native::window_title(window, super::TITLE);
        cx.new(|cx| build(window, cx))
    })
    .inspect_err(|error| {
        tracing::info!(
            "meeting indicator opens as a normal window here (no layer shell): {error:#}"
        )
    })
    .ok()
    .map(|handle| (handle, (screen.frame.x, screen.frame.y)))
}

pub(super) fn opened(
    handle: WindowHandle<Indicator>,
    layer: Option<(f64, f64)>,
    frame: Rect,
    cx: &mut App,
) {
    let place = match layer {
        Some(display) => Place::Layer { display },
        None if cap_recording::screenshot::uses_wayland_portal() => Place::Window,
        None => Place::X11,
    };
    let own: AnyWindowHandle = handle.into();
    let tour = tour_keeps_it_up();
    let hide = hides_for(cx.active_window(), own, tour);
    handle
        .update(cx, |indicator, window, cx| {
            let state = &mut indicator.linux;
            state.place = place;
            state.handle = Some(handle);
            state.frame = frame;
            state.scale = f64::from(window.scale_factor());
            state.tour = tour;
            if hide {
                indicator.set_hidden(true, Duration::ZERO, window, cx);
            }
        })
        .ok();
    tracing::info!(?place, hidden = hide, "meeting indicator placed");
    watch_windows(handle, cx);
}

/// gpui tells each window when it gains or loses focus and has no app-wide
/// event, so the indicator listens on every other Cap window it does not
/// listen on yet, and forgets the ones that closed.
fn watch_windows(handle: WindowHandle<Indicator>, cx: &mut App) {
    let own: AnyWindowHandle = handle.into();
    let windows: Vec<AnyWindowHandle> = cx
        .windows()
        .into_iter()
        .filter(|window| *window != own)
        .collect();
    let Ok(known) = handle.update(cx, |indicator, _, _| {
        indicator
            .linux
            .watchers
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
    }) else {
        return;
    };
    let mut added = Vec::new();
    for window in windows
        .iter()
        .filter(|window| !known.contains(&window.window_id()))
    {
        let watcher = window.update(cx, |_, window, cx| {
            cx.new(|cx: &mut Context<Watcher>| {
                cx.observe_window_activation(window, move |_, _, cx| focus_moved(handle, cx))
                    .detach();
                Watcher
            })
        });
        if let Ok(watcher) = watcher {
            added.push((window.window_id(), watcher));
        }
    }
    let ids: Vec<WindowId> = windows.iter().map(|window| window.window_id()).collect();
    handle
        .update(cx, |indicator, _, _| {
            let watchers = &mut indicator.linux.watchers;
            watchers.retain(|(id, _)| ids.contains(id));
            watchers.extend(added);
        })
        .ok();
    focus_moved(handle, cx);
}

fn focus_moved(handle: WindowHandle<Indicator>, cx: &mut App) {
    let check = cx.spawn(async move |cx| {
        cx.background_executor().timer(FOCUS_SETTLES).await;
        cx.update(|cx| {
            let fade = native::motion(cx, native::FADE_OUT);
            let active = cx.active_window();
            handle
                .update(cx, |indicator, window, cx| {
                    let hide = hides_for(active, handle.into(), indicator.linux.tour);
                    if indicator.linux.hidden != hide {
                        indicator.set_hidden(hide, fade, window, cx);
                    }
                })
                .ok();
        });
    });
    handle
        .update(cx, |indicator, _, _| indicator.linux.check = Some(check))
        .ok();
}

impl Indicator {
    pub(super) fn moves_itself(&self) -> bool {
        self.linux.place != Place::Window
    }

    /// The pointer in global points: the X server's on X11; on a layer
    /// surface, its own origin plus where the pointer is on it.
    fn global_pointer(&self, position: gpui::Point<Pixels>) -> Option<(f64, f64)> {
        match self.linux.place {
            Place::X11 => {
                let scale = self.linux.scale.max(1.);
                crate::x11_query::pointer().map(|(x, y)| (x / scale, y / scale))
            }
            Place::Layer { .. } => Some((
                self.linux.frame.x + f64::from(position.x),
                self.linux.frame.y + f64::from(position.y),
            )),
            Place::Window => None,
        }
    }

    /// A press on the body where Cap moves the window itself. False where the
    /// desktop does (GNOME), which then takes the ordinary path.
    pub(super) fn linux_press(
        &mut self,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.moves_itself() {
            // The desktop moves it here, but a press a button took is still
            // that button's, once: the ordinary path never clears the flag.
            return std::mem::take(&mut self.button_pressed);
        }
        if std::mem::take(&mut self.button_pressed) || self.linux.hidden {
            return true;
        }
        let Some(cursor) = self.global_pointer(position) else {
            return false;
        };
        self.linux.glide = None;
        self.drag = Some(super::Drag {
            cursor,
            frame: self.linux.frame,
            moved: false,
        });
        cx.notify();
        true
    }

    /// The pointer moved with the button held. False where the desktop
    /// moves the window.
    pub(super) fn linux_drag_move(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.moves_itself() {
            return false;
        }
        let Some(cursor) = self.global_pointer(position) else {
            return true;
        };
        let expanded = self.expanded;
        let Some(drag) = self.drag.as_mut() else {
            return true;
        };
        if !drag.moved && !model::dragged(drag.cursor, cursor) {
            return true;
        }
        let first = !drag.moved;
        drag.moved = true;
        let (target, (frame, from)) = drag_step((drag.frame, drag.cursor), cursor, expanded);
        drag.frame = frame;
        drag.cursor = from;
        if expanded && first {
            self.expanded = false;
            self.collapse = None;
            cx.notify();
        }
        self.apply_frame(target, window);
        true
    }

    pub(super) fn linux_snap(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.moves_itself() {
            return false;
        }
        let frame = self.linux.frame;
        let screens = native::screens(cx);
        if let Some(other) = other_display(
            self.hiding.is_some(),
            self.linux.place,
            self.screen.as_deref(),
            frame,
            &screens,
        ) {
            self.move_to_display(other, frame, cx);
            return true;
        }
        // A layer surface lives on one display: it settles there.
        let screen = match self.linux.place {
            Place::Layer { .. } => self
                .screen
                .as_ref()
                .and_then(|id| screens.iter().find(|screen| &screen.id == id))
                .or_else(|| model::screen_for_point(&screens, Some(frame.center()))),
            _ => model::screen_for_point(&screens, Some(frame.center())),
        };
        let Some(screen) = screen.cloned() else {
            return true;
        };
        self.dock = model::snap(screen.visible, frame);
        self.screen = Some(screen.id.clone());
        super::remember(&screen.id, self.dock, cx);
        let target = model::indicator_frame(screen.visible, self.dock, self.width());
        self.glide_to(target, native::motion(cx, SETTLE), cx);
        self.update_expansion(cx);
        true
    }

    /// A layer surface cannot cross to another output: the indicator opens
    /// again on the display it was dropped on, settled where it was let go and
    /// remembered there.
    fn move_to_display(&mut self, screen: native::Screen, frame: Rect, cx: &mut Context<Self>) {
        let dock = model::snap(screen.visible, frame);
        tracing::info!(display = %screen.id, "meeting indicator moves to another display");
        self.drag = None;
        let own = self.linux.handle.map(|handle| handle.window_id());
        let display = screen.id.clone();
        cx.spawn(async move |_, cx| {
            let write = cx.background_executor().spawn(async move {
                crate::store::update(|state| {
                    let memory = state.meeting_indicator.get_or_insert_default();
                    memory.last_display = Some(display.clone());
                    memory
                        .docks
                        .retain(|remembered| remembered.display != display);
                    memory.docks.push(crate::store::RememberedIndicatorDock {
                        display,
                        right: dock.right(),
                        y: dock.y,
                        x: Some(dock.x),
                    });
                });
            });
            write.await;
            cx.update(|cx| {
                // The meeting may have stopped, or the indicator been turned
                // off, while the spot was written.
                let current = cx
                    .try_global::<super::IndicatorSlot>()
                    .and_then(|slot| slot.handle)
                    .map(|handle| handle.window_id());
                if current.is_none() || current != own || !super::wanted(cx) {
                    return;
                }
                super::close(cx);
                super::open_window(cx);
            });
        })
        .detach();
    }

    fn glide_to(&mut self, to: Rect, duration: Duration, cx: &mut Context<Self>) {
        let Some(handle) = self.linux.handle else {
            return;
        };
        let from = self.linux.frame;
        self.linux.glide = Some(cx.spawn(async move |_, cx| {
            let start = Instant::now();
            loop {
                let t = if duration.is_zero() {
                    1.
                } else {
                    start.elapsed().as_secs_f64() / duration.as_secs_f64()
                };
                let frame = glide_at(from, to, t);
                let alive = cx.update(|cx| {
                    handle
                        .update(cx, |indicator, window, _| {
                            indicator.apply_frame(frame, window)
                        })
                        .is_ok()
                });
                if !alive || t >= 1. {
                    return;
                }
                cx.background_executor().timer(FRAME).await;
            }
        }));
    }

    pub(super) fn linux_fit_width(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = self.width();
        let frame = self.linux.frame;
        if (frame.w - want).abs() < 0.5 || self.drag.as_ref().is_some_and(|drag| drag.moved) {
            return;
        }
        let x = if self.dock.right() {
            frame.x + frame.w - want
        } else {
            frame.x
        };
        let target = Rect::new(x, frame.y, want, model::INDICATOR_HEIGHT);
        self.linux.glide = None;
        self.linux.frame = target;
        let entity = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            entity
                .update(cx, |indicator, _| indicator.apply_frame(target, window))
                .ok();
        });
    }

    fn apply_frame(&mut self, frame: Rect, window: &mut Window) {
        let now = window.bounds().size;
        let resized = (f64::from(now.width) - frame.w).abs() > 0.5
            || (f64::from(now.height) - frame.h).abs() > 0.5;
        self.linux.frame = frame;
        match self.linux.place {
            Place::X11 => {
                crate::platform::set_x11_window_frame(
                    window,
                    (
                        frame.x as f32,
                        frame.y as f32,
                        frame.w as f32,
                        frame.h as f32,
                    ),
                );
            }
            Place::Layer { display } => {
                let moved = window.set_layer_shell_margin(
                    (frame.y - display.1).round() as i32,
                    0,
                    0,
                    (frame.x - display.0).round() as i32,
                );
                if !moved {
                    tracing::warn!(
                        "the meeting indicator's layer surface did not take its margins"
                    );
                }
                if resized {
                    window.resize(size(px(frame.w as f32), px(frame.h as f32)));
                }
            }
            Place::Window => {}
        }
    }

    /// Fades out and lets clicks through while Cap is in front (X11 also
    /// unmaps it once faded); fades back in when another app is.
    fn set_hidden(
        &mut self,
        hidden: bool,
        fade: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let (from, _) = fade_at(self.linux.fade, now);
        let from = if self.linux.fade.is_none() && self.linux.hidden {
            0.
        } else {
            from
        };
        self.linux.hidden = hidden;
        self.linux.fade = Some((now, from, if hidden { 0. } else { 1. }, fade));
        self.linux.unmap = None;
        if hidden {
            self.drag = None;
            crate::linux_input::set_click_through(window, true);
            if self.linux.place == Place::X11 {
                let handle = self.linux.handle;
                self.linux.unmap = Some(cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(fade).await;
                    cx.update(|cx| {
                        let Some(handle) = handle else { return };
                        handle
                            .update(cx, |indicator, window, _| {
                                if indicator.linux.hidden
                                    && let Err(error) =
                                        crate::platform::set_x11_window_visible(window, false)
                                {
                                    tracing::info!(%error, "meeting indicator not unmapped");
                                }
                            })
                            .ok();
                    });
                }));
            }
        } else {
            if self.linux.place == Place::X11 {
                if let Err(error) = crate::platform::set_x11_window_visible(window, true) {
                    tracing::info!(%error, "meeting indicator not mapped");
                }
                let frame = self.linux.frame;
                self.apply_frame(frame, window);
            }
            crate::linux_input::set_click_through(window, false);
        }
        tracing::info!(hidden, "meeting indicator hidden while Cap is in front");
        cx.notify();
    }

    /// Before a frame: listen on Cap windows opened since the last one, and
    /// the opacity to draw at (asking for the next frame while it fades).
    pub(super) fn linux_opacity(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        if let Some(handle) = self.linux.handle {
            let own: AnyWindowHandle = handle.into();
            let others = cx.windows().into_iter().filter(|other| *other != own);
            let unseen = others
                .filter(|other| {
                    !self
                        .linux
                        .watchers
                        .iter()
                        .any(|(id, _)| *id == other.window_id())
                })
                .count();
            if unseen > 0 {
                cx.defer(move |cx| watch_windows(handle, cx));
            }
        }
        let (opacity, fading) = fade_at(self.linux.fade, Instant::now());
        if fading {
            window.request_animation_frame();
        } else if self.linux.fade.is_some_and(|(_, _, to, _)| to >= 1.) {
            self.linux.fade = None;
        }
        opacity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_is_placed_from_the_display_edge_and_never_takes_the_keyboard() {
        let display = Rect::new(1920., 0., 1920., 1080.);
        let frame = Rect::new(
            1920. + 1748.,
            600.,
            model::INDICATOR_WIDTH,
            model::INDICATOR_HEIGHT,
        );
        let WindowKind::LayerShell(options) = layer_kind(frame, display) else {
            panic!("the indicator is not a layer-shell surface");
        };
        assert_eq!(options.exclusive_zone, Some(px(-1.)));
        assert_eq!(options.margin, Some((px(600.), px(0.), px(0.), px(1748.))));
        assert!(matches!(
            options.keyboard_interactivity,
            gpui::layer_shell::KeyboardInteractivity::None
        ));
        assert!(matches!(options.layer, gpui::layer_shell::Layer::Overlay));
        let fractional = Rect::new(
            1920. + 12.,
            275.6,
            model::INDICATOR_WIDTH,
            model::INDICATOR_HEIGHT,
        );
        let WindowKind::LayerShell(options) = layer_kind(fractional, display) else {
            panic!("the indicator is not a layer-shell surface");
        };
        assert_eq!(
            options.margin,
            Some((px(276.), px(0.), px(0.), px(12.))),
            "reopened on the pixel a move rounds to"
        );
        assert_eq!(options.namespace, "cap-meeting-indicator");
    }

    #[test]
    fn it_hides_while_another_cap_window_is_active_and_never_for_itself() {
        let (own, notes) = (7, 3);
        assert!(hides_for(Some(notes), own, false));
        assert!(
            !hides_for(None, own, false),
            "another app is active: it shows"
        );
        assert!(!hides_for(Some(own), own, false));
        assert!(
            !hides_for(Some(notes), own, true),
            "a debug tour keeps it up"
        );
    }

    #[test]
    fn a_drag_follows_the_pointer_and_a_wide_one_narrows_under_it() {
        let start = Rect::new(1000., 500., model::INDICATOR_WIDTH, model::INDICATOR_HEIGHT);
        let moved = dragged_frame(start, (1080., 524.), (480., 224.), false);
        assert_eq!(
            moved,
            Rect::new(400., 200., model::INDICATOR_WIDTH, model::INDICATOR_HEIGHT)
        );
        let wide = Rect::new(
            820.,
            500.,
            model::INDICATOR_EXPANDED_WIDTH,
            model::INDICATOR_HEIGHT,
        );
        let narrowed = dragged_frame(wide, (1000., 524.), (700., 524.), true);
        assert_eq!(narrowed.w, model::INDICATOR_WIDTH);
        assert_eq!(narrowed.x, 700. - model::INDICATOR_WIDTH / 2.);
    }

    #[test]
    fn a_layer_dropped_over_another_display_moves_there_and_x11_never_does() {
        let screen = |id: &str, x: f64| native::Screen {
            id: id.into(),
            frame: Rect::new(x, 0., 1920., 1080.),
            visible: Rect::new(x, 0., 1920., 1080.),
        };
        let screens = [screen("A", 0.), screen("B", 1920.)];
        let layer = Place::Layer { display: (0., 0.) };
        let over_b = Rect::new(2100., 400., model::INDICATOR_WIDTH, model::INDICATOR_HEIGHT);
        let over_a = Rect::new(300., 400., model::INDICATOR_WIDTH, model::INDICATOR_HEIGHT);
        let off = Rect::new(5000., 400., model::INDICATOR_WIDTH, model::INDICATOR_HEIGHT);
        assert_eq!(
            other_display(false, layer, Some("A"), over_b, &screens).map(|s| s.id),
            Some("B".into())
        );
        assert_eq!(
            other_display(false, layer, Some("A"), over_a, &screens),
            None,
            "its own display"
        );
        assert_eq!(
            other_display(false, layer, Some("A"), off, &screens),
            None,
            "off every display"
        );
        assert_eq!(
            other_display(false, Place::X11, Some("A"), over_b, &screens),
            None
        );
        assert_eq!(
            other_display(true, layer, Some("A"), over_b, &screens),
            None,
            "a dismissed indicator never reopens on another display"
        );
        assert_eq!(
            other_display(false, Place::Window, Some("A"), over_b, &screens),
            None
        );
    }

    #[test]
    fn a_wide_indicator_stays_narrow_for_the_rest_of_the_drag() {
        let wide = Rect::new(
            820.,
            500.,
            model::INDICATOR_EXPANDED_WIDTH,
            model::INDICATOR_HEIGHT,
        );
        let (first, grab) = drag_step((wide, (1000., 524.)), (700., 524.), true);
        assert_eq!(first.w, model::INDICATOR_WIDTH);
        assert_eq!(first.x, 700. - model::INDICATOR_WIDTH / 2.);
        let (second, _) = drag_step(grab, (800., 524.), false);
        assert_eq!(second.w, model::INDICATOR_WIDTH, "it widened again");
        assert_eq!(second.x, first.x + 100., "it jumped under the pointer");
    }

    #[test]
    fn a_glide_starts_where_it_is_and_lands_on_the_target() {
        let from = Rect::new(400., 200., 160., 48.);
        let to = Rect::new(12., 12., 160., 48.);
        assert_eq!(glide_at(from, to, 0.), from);
        assert_eq!(glide_at(from, to, 1.), to);
        assert_eq!(glide_at(from, to, 2.), to);
        let mid = glide_at(from, to, 0.5);
        assert!(
            mid.x < 206.,
            "eased out: past half way at half time ({})",
            mid.x
        );
    }

    #[test]
    fn a_fade_runs_from_where_it_was_to_its_end() {
        let start = Instant::now();
        let fade = Some((start, 1., 0., Duration::from_millis(160)));
        assert_eq!(fade_at(fade, start), (1., true));
        assert_eq!(fade_at(fade, start + Duration::from_millis(80)).0, 0.5);
        assert_eq!(
            fade_at(fade, start + Duration::from_millis(400)),
            (0., false)
        );
        assert_eq!(fade_at(None, start), (1., false));
        let instant = Some((start, 1., 0., Duration::ZERO));
        assert_eq!(fade_at(instant, start), (0., false));
    }
}
