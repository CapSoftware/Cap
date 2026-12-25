use anyhow::{Context as _, Result, ensure};
use cap_recording::screen_capture::xfwm;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};
use x11rb::{
    connection::Connection as _,
    protocol::{
        Event,
        composite::{ConnectionExt as _, Redirect},
        render::{ConnectionExt as _, CreatePictureAux, PictOp, QueryPictFormatsReply},
        shape::{ConnectionExt as _, SK, SO},
        xproto::{
            ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
            KeyButMask, MapState, Rectangle, StackMode, WindowClass,
        },
    },
    rust_connection::RustConnection,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Waiting,
    Ready,
    Visible,
    Lost,
}

enum Request {
    Attach(u32),
    BeginDrag,
}

pub struct Guard {
    sender: Sender<Request>,
    ready: Arc<AtomicBool>,
    visible: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

pub async fn available() -> bool {
    tokio::task::spawn_blocking(xfwm::available)
        .await
        .unwrap_or(false)
}

pub async fn prepare(area: Option<crate::camera_window::LinuxCameraPhysicalRect>) -> Result<Guard> {
    tokio::task::spawn_blocking(move || {
        let area = match area {
            None => None,
            Some(rect) => Some(Rectangle {
                x: rect.x.try_into()?,
                y: rect.y.try_into()?,
                width: rect.width.try_into()?,
                height: rect.height.try_into()?,
            }),
        };
        let output = xfwm::Output::prepare(area)?;
        let (sender, requests) = mpsc::channel();
        let ready = Arc::new(AtomicBool::new(false));
        let signal = ready.clone();
        let visible = Arc::new(AtomicBool::new(false));
        let painted = visible.clone();
        let thread = std::thread::Builder::new()
            .name("cap-x11-controls".into())
            .spawn(move || {
                if let Err(error) = run(output, requests, signal, painted) {
                    tracing::warn!("X11 recording controls closed: {error:#}");
                }
            })?;
        Ok(Guard {
            sender,
            ready,
            visible,
            thread,
        })
    })
    .await?
}

impl Guard {
    pub fn attach(&self, window: u32) -> Result<()> {
        ensure!(window != 0, "Missing X11 controls");
        self.sender
            .send(Request::Attach(window))
            .context("X11 controls unavailable")
    }

    pub fn begin_drag(&self) {
        let _ = self.sender.send(Request::BeginDrag);
    }

    pub fn status(&self) -> Status {
        if self.thread.is_finished() {
            Status::Lost
        } else if self.visible.load(Ordering::Acquire) {
            Status::Visible
        } else if self.ready.load(Ordering::Acquire) {
            Status::Ready
        } else {
            Status::Waiting
        }
    }
}

fn run(
    output: Arc<xfwm::Output>,
    requests: Receiver<Request>,
    ready: Arc<AtomicBool>,
    painted: Arc<AtomicBool>,
) -> Result<()> {
    let Ok(Request::Attach(panel)) = requests.recv_timeout(Duration::from_secs(4)) else {
        return Ok(());
    };
    let mut bar = Bar::attach(output, panel)?;
    let mut visible = false;
    loop {
        bar.output.validate()?;
        if bar.output.started() {
            bar.paint(!visible)?;
            if !visible {
                visible = true;
                painted.store(true, Ordering::Release);
            }
        }
        ready.store(true, Ordering::Release);
        match requests.recv_timeout(Duration::from_millis(16)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Request::BeginDrag) => bar.begin_drag()?,
            Ok(Request::Attach(_)) => anyhow::bail!("X11 controls already attached"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Region {
    x: i16,
    y: i16,
    width: u16,
    height: u16,
}

impl Region {
    fn positioned(self, x: i32, y: i32, (width, height): (u16, u16)) -> Result<Self> {
        ensure!(
            self.width <= width && self.height <= height,
            "X11 controls cannot fit"
        );
        Ok(Self {
            x: x.clamp(0, i32::from(width - self.width)).try_into()?,
            y: y.clamp(0, i32::from(height - self.height)).try_into()?,
            ..self
        })
    }

    fn validate(self, (width, height): (u16, u16)) -> Result<Self> {
        ensure!(
            self.x >= 0
                && self.y >= 0
                && self.width > 0
                && self.height > 0
                && u32::from(self.x as u16) + u32::from(self.width) <= u32::from(width)
                && u32::from(self.y as u16) + u32::from(self.height) <= u32::from(height),
            "X11 controls are outside the display"
        );
        Ok(self)
    }
}

fn format(reply: &QueryPictFormatsReply, visual: u32, depth: u8) -> Result<u32> {
    let id = reply
        .screens
        .first()
        .context("Missing X11 screen")?
        .depths
        .iter()
        .filter(|d| d.depth == depth)
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual == visual)
        .context("Missing X11 visual")?
        .format;
    ensure!(
        reply.formats.iter().any(|f| f.id == id
            && f.depth == depth
            && f.direct.alpha_mask == if depth == 32 { 255 } else { 0 }),
        "Unexpected X11 alpha format"
    );
    Ok(id)
}

struct Bar {
    connection: RustConnection,
    output: Arc<xfwm::Output>,
    wrapper: u32,
    panel: u32,
    mirror: u32,
    source: u32,
    buffer: u32,
    destination: u32,
    gc: u32,
    last: Region,
    grip: Option<(i16, i16)>,
    root: u32,
}

impl Bar {
    fn attach(output: Arc<xfwm::Output>, panel: u32) -> Result<Self> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = &connection.setup().roots[screen];
        let attributes = connection.get_window_attributes(panel)?.reply()?;
        let geometry = connection.get_geometry(panel)?.reply()?;
        let (width, height) = output.dimensions();
        ensure!(
            attributes.override_redirect
                && geometry.depth == 32
                && geometry.border_width == 0
                && geometry.root == root.root
                && connection.query_tree(panel)?.reply()?.parent == root.root,
            "Expected a transparent X11 popup"
        );
        let region = Region {
            x: geometry.x,
            y: geometry.y,
            width: geometry.width,
            height: geometry.height,
        }
        .validate((width, height))?;
        connection.shape_query_version()?.reply()?;
        connection.render_query_version(0, 11)?.reply()?;
        connection.composite_query_version(0, 4)?.reply()?;
        let formats = connection.render_query_pict_formats()?.reply()?;
        let rgb = format(&formats, root.root_visual, 24)?;
        let argb = format(&formats, attributes.visual, 32)?;
        let colormap = connection.generate_id()?;
        connection
            .create_colormap(ColormapAlloc::NONE, colormap, root.root, attributes.visual)?
            .check()?;
        let wrapper = connection.generate_id()?;
        let mirror = connection.generate_id()?;
        let source = connection.generate_id()?;
        let buffer = connection.generate_id()?;
        let destination = connection.generate_id()?;
        let gc = connection.generate_id()?;
        // GPUI receives native XI2 input in an otherwise transparent desktop
        // window. Manual redirection keeps its pixels out of Xfwm's output.
        // Only the separate, input-transparent overlay presents those pixels.
        connection
            .create_window(
                32,
                wrapper,
                root.root,
                0,
                0,
                width,
                height,
                0,
                WindowClass::INPUT_OUTPUT,
                attributes.visual,
                &CreateWindowAux::new()
                    .override_redirect(1)
                    .colormap(colormap)
                    .background_pixel(0)
                    .border_pixel(0),
            )?
            .check()?;
        connection
            .shape_rectangles(
                SO::SET,
                SK::INPUT,
                x11rb::protocol::xproto::ClipOrdering::UNSORTED,
                wrapper,
                0,
                0,
                &[],
            )?
            .check()?;
        connection
            .create_window(
                24,
                mirror,
                output.overlay(),
                region.x,
                region.y,
                region.width,
                region.height,
                0,
                WindowClass::INPUT_OUTPUT,
                root.root_visual,
                &CreateWindowAux::new().override_redirect(1),
            )?
            .check()?;
        connection
            .create_gc(gc, mirror, &CreateGCAux::new().graphics_exposures(0))?
            .check()?;
        let root = root.root;
        let bar = Self {
            connection,
            output,
            wrapper,
            panel,
            mirror,
            source,
            buffer,
            destination,
            gc,
            last: region,
            grip: None,
            root,
        };
        let c = &bar.connection;
        c.unmap_window(panel)?.check()?;
        c.reparent_window(panel, wrapper, region.x, region.y)?
            .check()?;
        c.composite_redirect_window(panel, Redirect::MANUAL)?
            .check()?;
        c.shape_select_input(panel, true)?.check()?;
        c.map_window(wrapper)?.check()?;
        c.map_window(panel)?.check()?;
        c.render_create_picture(source, panel, argb, &CreatePictureAux::new())?
            .check()?;
        c.create_pixmap(24, buffer, mirror, region.width, region.height)?
            .check()?;
        c.render_create_picture(destination, buffer, rgb, &CreatePictureAux::new())?
            .check()?;
        bar.output.bind_controls(wrapper)?;
        Ok(bar)
    }

    fn begin_drag(&mut self) -> Result<()> {
        let pointer = self.connection.query_pointer(self.panel)?.reply()?;
        self.grip = (pointer.same_screen && pointer.mask.contains(KeyButMask::BUTTON1))
            .then_some((pointer.win_x, pointer.win_y));
        Ok(())
    }

    fn paint(&mut self, first: bool) -> Result<()> {
        let c = &self.connection;
        let attributes = c.get_window_attributes(self.panel)?;
        let parent = c.query_tree(self.panel)?;
        let geometry = c.get_geometry(self.panel)?.reply()?;
        ensure!(
            parent.reply()?.parent == self.wrapper
                && attributes.reply()?.map_state == MapState::VIEWABLE,
            "X11 controls detached"
        );
        let actual = Region {
            x: geometry.x,
            y: geometry.y,
            width: geometry.width,
            height: geometry.height,
        };
        let mut x = i32::from(actual.x);
        let mut y = i32::from(actual.y);
        if let Some((dx, dy)) = self.grip {
            let pointer = c.query_pointer(self.root)?.reply()?;
            if pointer.same_screen && pointer.mask.contains(KeyButMask::BUTTON1) {
                x = i32::from(pointer.root_x) - i32::from(dx);
                y = i32::from(pointer.root_y) - i32::from(dy);
            } else {
                self.grip = None;
            }
        }
        let area = actual.positioned(x, y, self.output.dimensions())?;
        if area != actual {
            c.configure_window(
                self.panel,
                &ConfigureWindowAux::new()
                    .x(i32::from(area.x))
                    .y(i32::from(area.y)),
            )?
            .check()?;
        }
        let mut shape = first || self.last != area;
        while let Some(event) = c.poll_for_event()? {
            match event {
                Event::ShapeNotify(_) => shape = true,
                Event::Error(error) => anyhow::bail!("X11 controls failed: {error:?}"),
                _ => {}
            }
        }
        if (area.width, area.height) != (self.last.width, self.last.height) {
            let formats = c.render_query_pict_formats()?.reply()?;
            let rgb = format(&formats, c.setup().roots[0].root_visual, 24)?;
            c.render_free_picture(self.destination)?.check()?;
            c.free_pixmap(self.buffer)?.check()?;
            c.create_pixmap(24, self.buffer, self.mirror, area.width, area.height)?
                .check()?;
            c.render_create_picture(self.destination, self.buffer, rgb, &CreatePictureAux::new())?
                .check()?;
        }
        if shape {
            c.configure_window(
                self.mirror,
                &ConfigureWindowAux::new()
                    .x(i32::from(area.x))
                    .y(i32::from(area.y))
                    .width(u32::from(area.width))
                    .height(u32::from(area.height)),
            )?
            .check()?;
            c.shape_combine(
                SO::SET,
                SK::INPUT,
                SK::BOUNDING,
                self.wrapper,
                area.x,
                area.y,
                self.panel,
            )?
            .check()?;
            c.shape_combine(
                SO::SET,
                SK::BOUNDING,
                SK::BOUNDING,
                self.mirror,
                0,
                0,
                self.panel,
            )?
            .check()?;
            self.last = area;
        }
        c.copy_area(
            self.output.drawable(),
            self.buffer,
            self.gc,
            area.x,
            area.y,
            0,
            0,
            area.width,
            area.height,
        )?;
        c.render_composite(
            PictOp::OVER,
            self.source,
            x11rb::NONE,
            self.destination,
            0,
            0,
            0,
            0,
            0,
            0,
            area.width,
            area.height,
        )?;
        if first {
            c.map_window(self.mirror)?.check()?;
        }
        c.copy_area(
            self.buffer,
            self.mirror,
            self.gc,
            0,
            0,
            0,
            0,
            area.width,
            area.height,
        )?;
        c.configure_window(
            self.wrapper,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )?
        .check()?;
        Ok(())
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        let c = &self.connection;
        let _ = c.unmap_window(self.panel);
        // Dropping the wrapper connection also destroys its children. Wait
        // for the server to detach the GPUI window before we disconnect.
        if let Ok(request) = c.reparent_window(self.panel, self.root, 0, 0) {
            let _ = request.check();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_drag_and_resize_to_desktop() {
        let area = Region {
            x: 40,
            y: 200,
            width: 380,
            height: 150,
        };
        let screen = (800, 600);
        assert_eq!(
            area.positioned(-10, 625, screen).unwrap(),
            Region {
                x: 0,
                y: 450,
                ..area
            }
        );
        assert_eq!(
            area.positioned(810, -17, screen).unwrap(),
            Region {
                x: 420,
                y: 0,
                ..area
            }
        );
        let taller = Region {
            height: 220,
            ..area
        };
        assert_eq!(taller.positioned(40, 450, screen).unwrap().y, 380);
        assert!(area.positioned(0, 0, (200, 600)).is_err());
        assert!(area.positioned(0, 0, (800, 100)).is_err());
    }

    #[test]
    fn refuse_inaccessible_controls() {
        let area = Region {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        assert!(area.validate((800, 600)).is_ok());
        for invalid in [
            Region { x: -1, ..area },
            Region { y: 1, ..area },
            Region { width: 0, ..area },
            Region {
                height: 601,
                ..area
            },
        ] {
            assert!(invalid.validate((800, 600)).is_err());
        }
    }
}
