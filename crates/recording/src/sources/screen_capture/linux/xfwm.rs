use anyhow::{Context as _, Result, ensure};
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
};
use x11rb::{
    connection::Connection as _,
    protocol::{
        Event,
        composite::{ConnectionExt as _, Redirect},
        shape::{ConnectionExt as _, SK},
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, ImageOrder,
            KeyButMask, MapState, Rectangle,
        },
    },
    rust_connection::RustConnection,
};

static ACTIVE: Mutex<Weak<Output>> = Mutex::new(Weak::new());

pub struct Output {
    connection: RustConnection,
    root: u32,
    overlay: u32,
    surface: u32,
    manager: u32,
    manager_atom: u32,
    pixmap: u32,
    width: u16,
    height: u16,
    recording_rect: (i16, i16, u16, u16),
    controls: OnceLock<u32>,
    started: AtomicBool,
    lost: AtomicBool,
}

fn atom(connection: &RustConnection, name: &[u8]) -> Result<u32> {
    let atom = connection.intern_atom(true, name)?.reply()?.atom;
    ensure!(atom != 0, "Desktop property unavailable");
    Ok(atom)
}

fn manager(connection: &RustConnection, root: u32) -> Result<(u32, u32)> {
    let cm = atom(connection, b"_NET_WM_CM_S0")?;
    let owner = connection.get_selection_owner(cm)?.reply()?.owner;
    ensure!(owner != 0, "Compositing is disabled");
    let check = atom(connection, b"_NET_SUPPORTING_WM_CHECK")?;
    for window in [root, owner] {
        let reply = connection
            .get_property(false, window, check, AtomEnum::WINDOW, 0, 1)?
            .reply()?;
        ensure!(
            reply.value32().and_then(|mut ids| ids.next()) == Some(owner),
            "The window manager does not own the compositor"
        );
    }
    let name = connection
        .get_property(
            false,
            owner,
            atom(connection, b"_NET_WM_NAME")?,
            atom(connection, b"UTF8_STRING")?,
            0,
            32,
        )?
        .reply()?;
    ensure!(name.value == b"Xfwm4", "Unsupported X11 compositor");
    Ok((cm, owner))
}

fn connect() -> Result<RustConnection> {
    let (connection, screen) = x11rb::connect(None)?;
    let setup = connection.setup();
    ensure!(
        screen == 0 && setup.roots.len() == 1 && setup.image_byte_order == ImageOrder::LSB_FIRST,
        "Unsupported X11 display"
    );
    let version = connection.composite_query_version(0, 4)?.reply()?;
    ensure!(
        version.major_version > 0 || version.minor_version >= 4,
        "XComposite 0.4 is required"
    );
    let root = &setup.roots[0];
    ensure!(
        root.root_depth == 24
            && root.allowed_depths.iter().any(|depth| depth
                .visuals
                .iter()
                .any(|v| v.visual_id == root.root_visual
                    && (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)))
            && setup
                .pixmap_formats
                .iter()
                .any(|f| f.depth == 24 && f.bits_per_pixel == 32),
        "Unsupported X11 pixel format"
    );
    Ok(connection)
}

pub fn available() -> bool {
    connect()
        .and_then(|connection| manager(&connection, connection.setup().roots[0].root))
        .is_ok()
}

impl Output {
    pub fn prepare(area: Option<Rectangle>) -> Result<Arc<Self>> {
        let mut active = ACTIVE
            .lock()
            .map_err(|_| anyhow::anyhow!("X11 capture unavailable"))?;
        ensure!(
            active.upgrade().is_none(),
            "X11 controls are already in use"
        );
        let connection = connect()?;
        let screen = &connection.setup().roots[0];
        let root = screen.root;
        let (manager_atom, manager) = manager(&connection, root)?;
        // Xfwm4 paints the complete desktop in one child of the Composite
        // overlay. Our controls are its sibling. Release our overlay claim
        // immediately so a compositor exit can still unmap the overlay.
        let overlay = connection
            .composite_get_overlay_window(root)?
            .reply()?
            .overlay_win;
        connection.composite_release_overlay_window(root)?.check()?;
        let tree = connection.query_tree(overlay)?.reply()?;
        let [surface] = tree.children[..] else {
            anyhow::bail!("Unexpected Xfwm4 output hierarchy")
        };
        ensure!(
            tree.parent == root
                && connection
                    .shape_get_rectangles(overlay, SK::INPUT)?
                    .reply()?
                    .rectangles
                    .is_empty(),
            "Unexpected Xfwm4 overlay"
        );
        let geometry = connection.get_geometry(surface)?.reply()?;
        let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
        ensure!(
            geometry.root == root
                && geometry.x == 0
                && geometry.y == 0
                && geometry.depth == 24
                && geometry.width == width
                && geometry.height == height
                && geometry.border_width == 0
                && width >= 480
                && height >= 320,
            "Unexpected Xfwm4 output size"
        );
        let recording_rect = recording_rect((width, height), area)?;
        for window in [root, overlay, surface, manager] {
            connection
                .change_window_attributes(
                    window,
                    &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
                )?
                .check()?;
        }
        connection
            .composite_redirect_window(surface, Redirect::AUTOMATIC)?
            .check()?;
        let pixmap = connection.generate_id()?;
        connection
            .composite_name_window_pixmap(surface, pixmap)?
            .check()?;
        let output = Arc::new(Self {
            connection,
            root,
            overlay,
            surface,
            manager,
            manager_atom,
            pixmap,
            width,
            height,
            recording_rect,
            controls: OnceLock::new(),
            started: AtomicBool::new(false),
            lost: AtomicBool::new(false),
        });
        output.validate()?;
        *active = Arc::downgrade(&output);
        Ok(output)
    }

    pub fn bind_controls(&self, wrapper: u32) -> Result<()> {
        self.controls
            .set(wrapper)
            .map_err(|_| anyhow::anyhow!("X11 controls already bound"))
    }

    pub fn overlay(&self) -> u32 {
        self.overlay
    }

    pub fn dimensions(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    fn check(&self) -> Result<()> {
        let attributes = self.connection.get_window_attributes(self.surface)?;
        let owner = self.connection.get_selection_owner(self.manager_atom)?;
        ensure!(
            attributes.reply()?.map_state == MapState::VIEWABLE
                && owner.reply()?.owner == self.manager,
            "Xfwm4 output is no longer visible"
        );
        while let Some(event) = self.connection.poll_for_event()? {
            if matches!(
                event,
                Event::UnmapNotify(_)
                    | Event::DestroyNotify(_)
                    | Event::ConfigureNotify(_)
                    | Event::ReparentNotify(_)
                    | Event::Error(_)
            ) {
                anyhow::bail!("Xfwm4 output changed");
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.lost.load(Ordering::Acquire), "Xfwm4 output was lost");
        self.check().inspect_err(|_| self.mark_lost())
    }

    pub(super) fn screenshot(
        root: u32,
        area: x11rb::protocol::xproto::Rectangle,
    ) -> Result<Option<Arc<Self>>> {
        let output = ACTIVE
            .lock()
            .map_err(|_| anyhow::anyhow!("X11 capture unavailable"))?
            .upgrade();
        if let Some(output) = &output {
            ensure!(
                output.root == root && includes((output.width, output.height), area),
                "The screenshot is outside the protected display"
            );
            output.validate()?;
        }
        Ok(output)
    }

    pub(super) fn recording(
        root: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> Result<Option<Arc<Self>>> {
        let output = ACTIVE
            .lock()
            .map_err(|_| anyhow::anyhow!("X11 capture unavailable"))?
            .upgrade();
        if let Some(output) = &output {
            ensure!(
                output.root == root && output.recording_rect == (x, y, width, height),
                "X11 recording bounds changed after preparing floating controls"
            );
            output.validate()?;
        }
        Ok(output)
    }

    pub(super) fn mark_lost(&self) {
        self.lost.store(true, Ordering::Release);
    }

    pub fn drawable(&self) -> u32 {
        self.pixmap
    }

    pub(super) fn confirm_frame(&self) -> Result<()> {
        self.validate()
            .context("X11 recording controls lost their capture source")?;
        self.started.store(true, Ordering::Release);
        Ok(())
    }
}

#[derive(Default)]
struct Buttons {
    held: KeyButMask,
    hidden: KeyButMask,
}

impl Buttons {
    fn update(&mut self, held: KeyButMask, over_controls: bool) {
        // Both edges seed auto-zoom. A drag keeps the owner of its press even
        // when it leaves the shaped input window before the release.
        if over_controls {
            self.hidden |= held.remove(self.held);
        }
        self.held = held;
        self.hidden &= held;
    }

    fn visible(&self) -> KeyButMask {
        self.held.remove(self.hidden)
    }
}

pub(crate) fn mouse_reader(
    device: &device_query::DeviceState,
) -> impl FnMut() -> device_query::MouseState + '_ {
    use device_query::DeviceQuery as _;

    let output = ACTIVE.lock().ok().and_then(|active| active.upgrade());
    let mut buttons = Buttons::default();
    let mut coords = (0, 0);
    move || {
        let Some(output) = &output else {
            return device.get_mouse();
        };
        if let Ok(request) = output.connection.query_pointer(output.root)
            && let Ok(pointer) = request.reply()
            && pointer.same_screen
        {
            coords = (i32::from(pointer.root_x), i32::from(pointer.root_y));
            buttons.update(pointer.mask, output.controls.get() == Some(&pointer.child));
        }
        let visible = buttons.visible();
        device_query::MouseState {
            coords,
            button_pressed: vec![
                false,
                visible.contains(KeyButMask::BUTTON1),
                visible.contains(KeyButMask::BUTTON2),
                visible.contains(KeyButMask::BUTTON3),
                visible.contains(KeyButMask::BUTTON4),
                visible.contains(KeyButMask::BUTTON5),
            ],
        }
    }
}

#[test]
fn controls_drags_suppress_both_edges_until_release() {
    let mut buttons = Buttons::default();
    let left = KeyButMask::BUTTON1;
    let up = KeyButMask::default();
    for (held, over_controls) in [(left, true), (left, false), (up, false)] {
        buttons.update(held, over_controls);
        assert_eq!(buttons.visible(), up);
    }
    buttons.update(left, false);
    assert_eq!(buttons.visible(), left);
}

#[test]
fn desktop_drags_survive_crossing_controls_and_other_buttons() {
    let mut buttons = Buttons::default();
    let left = KeyButMask::BUTTON1;
    let right = KeyButMask::BUTTON3;
    buttons.update(left, false);
    buttons.update(left | right, true);
    assert_eq!(buttons.visible(), left);
    buttons.update(right, true);
    assert_eq!(buttons.visible(), KeyButMask::default());
    buttons.update(right, false);
    assert_eq!(buttons.visible(), KeyButMask::default());
}

fn recording_rect(
    (width, height): (u16, u16),
    area: Option<Rectangle>,
) -> Result<(i16, i16, u16, u16)> {
    let area = area.unwrap_or(Rectangle {
        x: 0,
        y: 0,
        width: width & !1,
        height: height & !1,
    });
    ensure!(
        includes((width, height), area) && area.width & 1 == 0 && area.height & 1 == 0,
        "Invalid X11 recording bounds for the protected display"
    );
    Ok((area.x, area.y, area.width, area.height))
}

fn includes((width, height): (u16, u16), area: Rectangle) -> bool {
    area.x >= 0
        && area.y >= 0
        && area.width > 0
        && area.height > 0
        && i32::from(area.x) + i32::from(area.width) <= i32::from(width)
        && i32::from(area.y) + i32::from(area.height) <= i32::from(height)
}

#[test]
fn screenshots_stay_on_the_protected_display_including_odd_edges() {
    let valid = |x, y, width, height| {
        includes(
            (1281, 721),
            Rectangle {
                x,
                y,
                width,
                height,
            },
        )
    };
    assert!(valid(0, 0, 1281, 721));
    assert!(valid(914, 423, 367, 298));
    assert!(!valid(-1, 0, 32, 32));
    assert!(!valid(0, 0, 0, 1));
    assert!(!valid(1, 0, 1281, 721));
    assert!(!valid(0, 1, 1281, 721));
    assert!(!valid(i16::MAX, 0, u16::MAX, 1));
}

#[test]
fn protected_recording_pins_the_even_crop_at_its_original_offset() {
    let bounds = (1281, 721);
    assert_eq!(recording_rect(bounds, None).unwrap(), (0, 0, 1280, 720));
    let rect = |x, y, width, height| {
        recording_rect(
            bounds,
            Some(Rectangle {
                x,
                y,
                width,
                height,
            }),
        )
    };
    assert_eq!(rect(13, 9, 1268, 712).unwrap(), (13, 9, 1268, 712));
    assert!(rect(14, 9, 1268, 712).is_err());
    assert!(rect(13, 10, 1268, 712).is_err());
    assert!(rect(13, 9, 1267, 712).is_err());
    assert!(rect(13, 9, 1268, 711).is_err());
    assert!(rect(-1, 9, 1268, 712).is_err());
    assert!(rect(13, 9, 0, 712).is_err());
}
