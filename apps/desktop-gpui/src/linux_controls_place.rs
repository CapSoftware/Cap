//! Where the recording controls can stay on screen during a display or area
//! recording without being in the video.
//!
//! Linux has no way to leave one window out of a capture, so a window is kept
//! only where it is provably outside what is recorded: on another display, or
//! outside the recorded area. Rectangles are global logical points.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn right(&self) -> f64 {
        self.x + self.width
    }

    fn bottom(&self) -> f64 {
        self.y + self.height
    }

    /// True when the two share any pixel.
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn contains(&self, other: &Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    fn is_usable(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
            && self.width > 0.
            && self.height > 0.
    }
}

/// What the desktop lets Cap do with the controls' window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    /// X11: Cap places its own window.
    X11,
    /// Wayland with layer-shell (KDE, wlroots): Cap picks the output and the
    /// place on it.
    LayerShell,
    /// Wayland without layer-shell (GNOME): Cap picks the display, the
    /// desktop the place on it.
    Placed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Screen<Id> {
    pub id: Id,
    pub bounds: Rect,
}

#[derive(Clone, Debug)]
pub struct Request<'a, Id> {
    pub desktop: Desktop,
    pub screens: &'a [Screen<Id>],
    /// The display being recorded.
    pub recorded: &'a Id,
    /// The recorded part of that display, for an area recording.
    pub area: Option<Rect>,
    /// The display the person is using (the main window's), tried first.
    pub preferred: Option<&'a Id>,
    /// The controls' window size.
    pub size: (f64, f64),
    /// Distance from the bottom of a display, as on every recording.
    pub bottom_offset: f64,
    /// Space left between the controls and a recorded area.
    pub gap: f64,
    /// How far the controls' window can grow downward (its settings panel).
    /// Above an area that room is kept clear of the area too.
    pub growth: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place<Id> {
    /// The controls' window goes exactly here (global points) on `screen`.
    At { screen: Id, origin: (f64, f64) },
    /// The desktop places the window; it opens on `screen`.
    OnScreen { screen: Id },
}

impl<Id> Place<Id> {
    pub fn screen(&self) -> &Id {
        match self {
            Place::At { screen, .. } | Place::OnScreen { screen } => screen,
        }
    }
}

/// A place for the controls outside what is recorded, or `None` where there
/// is none and Cap has to hide while it records.
pub fn controls_place<Id: Clone + PartialEq>(request: &Request<'_, Id>) -> Option<Place<Id>> {
    let (width, height) = request.size;
    if !(width.is_finite() && height.is_finite() && width > 0. && height > 0.) {
        return None;
    }
    let recorded = request
        .screens
        .iter()
        .find(|screen| &screen.id == request.recorded)?;
    if !recorded.bounds.is_usable() {
        return None;
    }

    if request.desktop != Desktop::Placed
        && let Some(area) = request.area.filter(Rect::is_usable)
        && let Some(origin) = outside_area(recorded.bounds, area, request)
    {
        return Some(Place::At {
            screen: recorded.id.clone(),
            origin,
        });
    }

    let preferred = request
        .preferred
        .and_then(|id| request.screens.iter().find(|screen| &screen.id == id));
    let others = preferred
        .into_iter()
        .chain(request.screens.iter())
        .filter(|screen| screen.id != recorded.id && screen.bounds.is_usable())
        // A screen the recorded one overlaps (a mirror) is recorded too.
        .filter(|screen| !screen.bounds.overlaps(&recorded.bounds));

    match request.desktop {
        Desktop::X11 | Desktop::LayerShell => others
            .filter_map(|screen| {
                let origin = bottom_centre(screen.bounds, request)?;
                Some(Place::At {
                    screen: screen.id.clone(),
                    origin,
                })
            })
            .next(),
        // The desktop places the window on the display Cap names, where it
        // likes; only the display is Cap's to choose.
        Desktop::Placed => others
            .filter(|screen| screen.bounds.width >= width && screen.bounds.height >= height)
            .map(|screen| Place::OnScreen {
                screen: screen.id.clone(),
            })
            .next(),
    }
}

fn bottom_centre<Id>(screen: Rect, request: &Request<'_, Id>) -> Option<(f64, f64)> {
    let (width, height) = request.size;
    let x = screen.x + (screen.width - width) / 2.;
    let y = screen.bottom() - height - request.bottom_offset;
    let bar = Rect::new(x, y, width, height);
    screen.contains(&bar).then_some((x, y))
}

/// Below the area, then above, right and left of it, on its own display.
fn outside_area<Id>(screen: Rect, area: Rect, request: &Request<'_, Id>) -> Option<(f64, f64)> {
    let (width, height) = request.size;
    let gap = request.gap;
    let centre_x = (area.x + (area.width - width) / 2.)
        .clamp(screen.x, (screen.right() - width).max(screen.x));
    let centre_y = (area.y + (area.height - height) / 2.)
        .clamp(screen.y, (screen.bottom() - height).max(screen.y));
    let growth = request.growth.max(0.);
    // The window grows downward: above the area that growth must stay clear
    // of it too; below and beside it the growth moves away from the area.
    let candidates = [
        (centre_x, area.bottom() + gap, 0.),
        (centre_x, area.y - gap - height - growth, growth),
        (area.right() + gap, centre_y, 0.),
        (area.x - gap - width, centre_y, 0.),
    ];
    candidates
        .into_iter()
        .find(|&(x, y, reserved)| {
            let bar = Rect::new(x, y, width, height + reserved);
            screen.contains(&bar) && !bar.overlaps(&area)
        })
        .map(|(x, y, _)| (x, y))
}

/// A point in capture pixels as gpui points: capture coordinates on X11 are
/// physical pixels, gpui places windows in points.
pub fn to_points(value: (f64, f64), scale: f64) -> (f64, f64) {
    if scale.is_finite() && scale > 0. {
        (value.0 / scale, value.1 / scale)
    } else {
        value
    }
}

/// True when a window at `window` cannot be in a recording of `recorded`.
pub fn clear_of(window: Rect, recorded: Rect) -> bool {
    window.is_usable() && !window.overlaps(&recorded)
}

/// The display a Wayland screen share shows, from the position and size the
/// portal reported. With one display it can only be that one; with more, an
/// unreported or unmatched position leaves it unknown.
pub fn shared_screen<Id: Clone>(
    screens: &[Screen<Id>],
    position: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
) -> Option<Id> {
    if let [only] = screens {
        return Some(only.id.clone());
    }
    let (x, y) = position?;
    let mut matching = screens.iter().filter(|screen| {
        screen.bounds.x == f64::from(x)
            && screen.bounds.y == f64::from(y)
            && size.is_none_or(|(width, height)| {
                screen.bounds.width == f64::from(width) && screen.bounds.height == f64::from(height)
            })
    });
    let found = matching.next()?;
    matching.next().is_none().then(|| found.id.clone())
}

/// Whether the controls stay out of a share of `shared`. `on` is where the
/// controls are: the display Cap put them on, or the ones the desktop
/// reports them on. Controls next to a recorded area share its display and
/// stay out of the crop, which only Cap's own placement can promise.
pub fn controls_clear_of_share<Id: PartialEq>(
    place: &Place<Id>,
    area: bool,
    recorded: &Id,
    shared: Option<&Id>,
    on: &[Id],
) -> bool {
    let Some(shared) = shared else {
        return false;
    };
    if on.is_empty() {
        return false;
    }
    if !on.contains(shared) {
        return true;
    }
    area && shared == recorded
        && matches!(place, Place::At { screen, .. } if screen == recorded)
        && on.iter().all(|screen| screen == recorded)
}

/// True when the Wayland desktop offers layer-shell (KDE, wlroots), which
/// lets Cap put a window on a chosen output at a chosen place. Read once.
pub fn wayland_has_layer_shell() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| match probe_layer_shell() {
        Ok(has) => has,
        Err(error) => {
            tracing::warn!(%error, "could not read the Wayland globals");
            false
        }
    })
}

fn probe_layer_shell() -> anyhow::Result<bool> {
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry;
    use wayland_client::{Connection, Dispatch, QueueHandle};

    struct State;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    let connection = Connection::connect_to_env()?;
    let (globals, _queue) = registry_queue_init::<State>(&connection)?;
    Ok(globals.contents().with_list(|list| {
        list.iter()
            .any(|global| global.interface == "zwlr_layer_shell_v1")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f64, f64) = (300., 150.);

    fn screens() -> Vec<Screen<u32>> {
        vec![
            Screen {
                id: 1,
                bounds: Rect::new(0., 0., 1920., 1080.),
            },
            Screen {
                id: 2,
                bounds: Rect::new(1920., 0., 1920., 1080.),
            },
        ]
    }

    fn request<'a>(
        desktop: Desktop,
        screens: &'a [Screen<u32>],
        recorded: &'a u32,
        area: Option<Rect>,
        preferred: Option<&'a u32>,
    ) -> Request<'a, u32> {
        Request {
            desktop,
            screens,
            recorded,
            area,
            preferred,
            size: SIZE,
            bottom_offset: 120.,
            gap: 16.,
            growth: 0.,
        }
    }

    #[test]
    fn one_display_has_no_place() {
        let screens = &screens()[..1];
        for desktop in [Desktop::X11, Desktop::LayerShell, Desktop::Placed] {
            assert_eq!(
                controls_place(&request(desktop, screens, &1, None, Some(&1))),
                None
            );
        }
    }

    #[test]
    fn display_recording_puts_the_controls_on_the_other_display() {
        let screens = screens();
        for desktop in [Desktop::X11, Desktop::LayerShell] {
            let place = controls_place(&request(desktop, &screens, &1, None, None)).unwrap();
            assert_eq!(
                place,
                Place::At {
                    screen: 2,
                    origin: (1920. + 810., 1080. - 150. - 120.)
                }
            );
            let bar = match place {
                Place::At { origin, .. } => Rect::new(origin.0, origin.1, SIZE.0, SIZE.1),
                Place::OnScreen { .. } => unreachable!(),
            };
            assert!(clear_of(bar, screens[0].bounds));
        }
    }

    #[test]
    fn the_display_in_use_comes_first() {
        let mut screens = screens();
        screens.push(Screen {
            id: 3,
            bounds: Rect::new(3840., 0., 1920., 1080.),
        });
        let place = controls_place(&request(Desktop::X11, &screens, &1, None, Some(&3))).unwrap();
        assert_eq!(place.screen(), &3);
        // The recorded display is never "the one in use" for the controls.
        let place = controls_place(&request(Desktop::X11, &screens, &1, None, Some(&1))).unwrap();
        assert_eq!(place.screen(), &2);
    }

    #[test]
    fn a_placed_desktop_gets_another_display_only() {
        let screens = screens();
        for preferred in [Some(&2), Some(&1), None] {
            assert_eq!(
                controls_place(&request(Desktop::Placed, &screens, &1, None, preferred)),
                Some(Place::OnScreen { screen: 2 })
            );
        }
        assert_eq!(
            controls_place(&request(Desktop::Placed, &screens[..1], &1, None, Some(&1))),
            None
        );
    }

    #[test]
    fn area_recording_puts_the_controls_outside_the_area() {
        let screens = &screens()[..1];
        let area = Rect::new(200., 100., 800., 500.);
        for desktop in [Desktop::X11, Desktop::LayerShell] {
            let Some(Place::At { screen, origin }) =
                controls_place(&request(desktop, screens, &1, Some(area), None))
            else {
                panic!("expected a place");
            };
            assert_eq!(screen, 1);
            let bar = Rect::new(origin.0, origin.1, SIZE.0, SIZE.1);
            assert!(clear_of(bar, area));
            assert!(screens[0].bounds.contains(&bar));
            assert_eq!(origin, (450., 616.));
        }
    }

    #[test]
    fn area_tries_above_right_and_left() {
        let screens = &screens()[..1];
        // Touches the bottom: above.
        let area = Rect::new(200., 500., 800., 580.);
        let Some(Place::At { origin, .. }) =
            controls_place(&request(Desktop::X11, screens, &1, Some(area), None))
        else {
            panic!("expected a place");
        };
        assert_eq!(origin.1, 500. - 16. - 150.);
        // Full height: right.
        let area = Rect::new(0., 0., 1200., 1080.);
        let Some(Place::At { origin, .. }) =
            controls_place(&request(Desktop::X11, screens, &1, Some(area), None))
        else {
            panic!("expected a place");
        };
        assert_eq!(origin.0, 1216.);
        // Full height, flush right: left.
        let area = Rect::new(700., 0., 1220., 1080.);
        let Some(Place::At { origin, .. }) =
            controls_place(&request(Desktop::X11, screens, &1, Some(area), None))
        else {
            panic!("expected a place");
        };
        assert_eq!(origin.0, 700. - 16. - 300.);
    }

    #[test]
    fn the_settings_panel_never_grows_into_the_area() {
        let screens = &screens()[..1];
        let mut request = request(Desktop::X11, screens, &1, None, None);
        request.growth = 250.;
        // Room above for the bar and its panel: above, with the panel's room.
        request.area = Some(Rect::new(200., 500., 800., 580.));
        let Some(Place::At { origin, .. }) = controls_place(&request) else {
            panic!("expected a place");
        };
        assert_eq!(origin.1, 500. - 16. - 150. - 250.);
        // Room above for the bar only: right of the area, where the panel
        // grows beside it.
        let area = Rect::new(0., 300., 1200., 780.);
        request.area = Some(area);
        let Some(Place::At { origin, .. }) = controls_place(&request) else {
            panic!("expected a place");
        };
        assert_eq!(origin.0, 1216.);
        let grown = Rect::new(origin.0, origin.1, SIZE.0, SIZE.1 + 250.);
        assert!(clear_of(grown, area));
    }

    #[test]
    fn area_without_room_falls_back_to_another_display_or_none() {
        let full = Rect::new(10., 10., 1900., 1060.);
        let screens = screens();
        let place = controls_place(&request(Desktop::X11, &screens, &1, Some(full), None)).unwrap();
        assert_eq!(place.screen(), &2);
        assert_eq!(
            controls_place(&request(Desktop::X11, &screens[..1], &1, Some(full), None)),
            None
        );
    }

    #[test]
    fn a_placed_desktop_never_shares_the_area_display() {
        let area = Rect::new(200., 100., 400., 300.);
        assert_eq!(
            controls_place(&request(
                Desktop::Placed,
                &screens()[..1],
                &1,
                Some(area),
                Some(&1)
            )),
            None
        );
        assert_eq!(
            controls_place(&request(
                Desktop::Placed,
                &screens(),
                &1,
                Some(area),
                Some(&2)
            )),
            Some(Place::OnScreen { screen: 2 })
        );
    }

    #[test]
    fn a_mirrored_display_is_recorded_too() {
        let screens = vec![
            Screen {
                id: 1,
                bounds: Rect::new(0., 0., 1920., 1080.),
            },
            Screen {
                id: 2,
                bounds: Rect::new(0., 0., 1920., 1080.),
            },
        ];
        for desktop in [Desktop::X11, Desktop::LayerShell, Desktop::Placed] {
            assert_eq!(
                controls_place(&request(desktop, &screens, &1, None, Some(&2))),
                None
            );
        }
    }

    #[test]
    fn an_unknown_recorded_display_has_no_place() {
        assert_eq!(
            controls_place(&request(Desktop::X11, &screens(), &9, None, None)),
            None
        );
    }

    #[test]
    fn a_display_too_small_for_the_controls_is_skipped() {
        let screens = vec![
            Screen {
                id: 1,
                bounds: Rect::new(0., 0., 1920., 1080.),
            },
            Screen {
                id: 2,
                bounds: Rect::new(1920., 0., 200., 200.),
            },
        ];
        assert_eq!(
            controls_place(&request(Desktop::X11, &screens, &1, None, None)),
            None
        );
    }

    #[test]
    fn touching_edges_do_not_overlap() {
        let a = Rect::new(0., 0., 100., 100.);
        assert!(!a.overlaps(&Rect::new(100., 0., 50., 50.)));
        assert!(a.overlaps(&Rect::new(99., 0., 50., 50.)));
        assert!(!clear_of(Rect::new(f64::NAN, 0., 1., 1.), a));
    }

    #[test]
    fn the_share_is_matched_by_its_position() {
        let screens = screens();
        assert_eq!(
            shared_screen(&screens, Some((1920, 0)), Some((1920, 1080))),
            Some(2)
        );
        assert_eq!(shared_screen(&screens, Some((0, 0)), None), Some(1));
        assert_eq!(shared_screen(&screens, None, Some((1920, 1080))), None);
        assert_eq!(shared_screen(&screens, Some((5, 5)), None), None);
        assert_eq!(shared_screen(&screens[..1], None, None), Some(1));
        // Two displays at one position cannot be told apart.
        let mirrored = vec![
            screens[0].clone(),
            Screen {
                id: 2,
                bounds: screens[0].bounds,
            },
        ];
        assert_eq!(shared_screen(&mirrored, Some((0, 0)), None), None);
    }

    #[test]
    fn controls_on_the_shared_display_are_not_clear() {
        let other = Place::At {
            screen: 2,
            origin: (0., 0.),
        };
        // Display recording, controls on display 2.
        assert!(controls_clear_of_share(&other, false, &1, Some(&1), &[2]));
        assert!(!controls_clear_of_share(&other, false, &1, Some(&2), &[2]));
        // Unknown share or unknown place: not clear.
        assert!(!controls_clear_of_share(&other, false, &1, None, &[2]));
        assert!(!controls_clear_of_share(&other, false, &1, Some(&1), &[]));
        // A desktop-placed window that spans both displays.
        let placed = Place::OnScreen { screen: 2 };
        assert!(!controls_clear_of_share(
            &placed,
            false,
            &1,
            Some(&1),
            &[1, 2]
        ));
        // Next to an area on its own display: clear only while the share is
        // that display and the controls are only there.
        let beside = Place::At {
            screen: 1,
            origin: (0., 0.),
        };
        assert!(controls_clear_of_share(&beside, true, &1, Some(&1), &[1]));
        assert!(!controls_clear_of_share(&beside, false, &1, Some(&1), &[1]));
        assert!(!controls_clear_of_share(&placed, true, &1, Some(&1), &[1]));
    }

    #[test]
    fn a_2x_display_places_the_controls_in_points() {
        // Two 3840 x 2160 monitors at 2x: the controls are 600 x 300 pixels.
        let screens = vec![
            Screen {
                id: 1,
                bounds: Rect::new(0., 0., 3840., 2160.),
            },
            Screen {
                id: 2,
                bounds: Rect::new(3840., 0., 3840., 2160.),
            },
        ];
        let mut request = request(Desktop::X11, &screens, &1, None, None);
        request.size = (SIZE.0 * 2., SIZE.1 * 2.);
        request.bottom_offset = 240.;
        let Some(Place::At { origin, .. }) = controls_place(&request) else {
            panic!("expected a place");
        };
        assert_eq!(origin, (3840. + 1620., 2160. - 300. - 240.));
        // gpui gets points: the second monitor starts at 1920 points.
        assert_eq!(to_points(origin, 2.), (1920. + 810., 810.));
        assert_eq!(to_points(origin, 1.), origin);
        assert_eq!(to_points(origin, 0.), origin);
    }
}
