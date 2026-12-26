use anyhow::{anyhow, bail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct X11PixelFormat {
    bytes_per_pixel: usize,
    red: usize,
    green: usize,
    blue: usize,
}

impl X11PixelFormat {
    pub(super) fn from_visual(
        msb_first: bool,
        bits_per_pixel: u8,
        red_mask: u32,
        green_mask: u32,
        blue_mask: u32,
    ) -> anyhow::Result<Self> {
        let bytes_per_pixel = match bits_per_pixel {
            32 => 4,
            24 => 3,
            other => bail!("unsupported X11 visual: {other}bpp"),
        };

        let byte_index = |mask: u32| -> Option<usize> {
            let le_index = match mask {
                0x0000_00ff => 0,
                0x0000_ff00 => 1,
                0x00ff_0000 => 2,
                0xff00_0000 if bytes_per_pixel == 4 => 3,
                _ => return None,
            };
            Some(if msb_first {
                bytes_per_pixel - 1 - le_index
            } else {
                le_index
            })
        };

        let (Some(red), Some(green), Some(blue)) = (
            byte_index(red_mask),
            byte_index(green_mask),
            byte_index(blue_mask),
        ) else {
            bail!(
                "unsupported X11 visual masks: r={red_mask:#010x} g={green_mask:#010x} b={blue_mask:#010x}"
            );
        };

        if red == green || red == blue || green == blue {
            bail!("overlapping X11 channel masks: r={red} g={green} b={blue}");
        }

        Ok(Self {
            bytes_per_pixel,
            red,
            green,
            blue,
        })
    }

    pub(super) fn to_opaque_rgba(
        self,
        src: &[u8],
        width: usize,
        height: usize,
        stride: usize,
    ) -> Option<Vec<u8>> {
        if width == 0 || height == 0 {
            return None;
        }
        if self.bytes_per_pixel == 4 && (self.red, self.green, self.blue) == (2, 1, 0) {
            return cap_gpui_kernels::scroll::opaque_rgba(src, width, height, stride);
        }
        let src_row_bytes = width.checked_mul(self.bytes_per_pixel)?;
        let dst_row_bytes = width.checked_mul(4)?;
        if stride < src_row_bytes {
            return None;
        }
        let min_src = stride
            .checked_mul(height.checked_sub(1)?)?
            .checked_add(src_row_bytes)?;
        if src.len() < min_src {
            return None;
        }
        let mut rgba = vec![0u8; dst_row_bytes.checked_mul(height)?];
        let (r, g, b) = (self.red, self.green, self.blue);
        for (in_row, out_row) in src
            .chunks(stride)
            .take(height)
            .zip(rgba.chunks_exact_mut(dst_row_bytes))
        {
            for (px, dst) in in_row[..src_row_bytes]
                .chunks_exact(self.bytes_per_pixel)
                .zip(out_row.as_chunks_mut::<4>().0)
            {
                dst.copy_from_slice(&[px[r], px[g], px[b], 255]);
            }
        }
        Some(rgba)
    }
}

pub(super) fn x11_image_stride(width: u16, bits_per_pixel: u8, scanline_pad: u8) -> Option<usize> {
    if bits_per_pixel == 0 || scanline_pad == 0 || !scanline_pad.is_multiple_of(8) {
        return None;
    }
    let row_bits = usize::from(width).checked_mul(usize::from(bits_per_pixel))?;
    let pad_bytes = usize::from(scanline_pad / 8);
    row_bits.div_ceil(8).checked_next_multiple_of(pad_bytes)
}

pub(super) fn x11_image_size(
    width: u16,
    height: u16,
    bits_per_pixel: u8,
    scanline_pad: u8,
) -> Option<usize> {
    x11_image_stride(width, bits_per_pixel, scanline_pad)?.checked_mul(usize::from(height))
}

pub(super) fn x11_capture_rect(
    display_x: f64,
    display_y: f64,
    display_width: f64,
    display_height: f64,
    crop: Option<(f64, f64, f64, f64)>,
) -> anyhow::Result<(i32, i32, u32, u32)> {
    let finite_i32 = |value: f64, label: &str| -> anyhow::Result<f64> {
        if !value.is_finite() || value < i32::MIN as f64 || value > i32::MAX as f64 {
            bail!("invalid X11 {label}: {value}");
        }
        Ok(value)
    };
    let floor_i32 = |value: f64, label: &str| finite_i32(value, label).map(|v| v.floor() as i32);
    let ceil_i32 = |value: f64, label: &str| finite_i32(value, label).map(|v| v.ceil() as i32);

    let display_left = floor_i32(display_x, "display x")?;
    let display_top = floor_i32(display_y, "display y")?;
    let display_right = ceil_i32(display_x + display_width.max(1.0), "display right")?;
    let display_bottom = ceil_i32(display_y + display_height.max(1.0), "display bottom")?;

    if display_right - display_left < 1 || display_bottom - display_top < 1 {
        bail!("X11 display bounds are too small for capture");
    }

    let (raw_left, raw_top, raw_right, raw_bottom) = match crop {
        Some((x, y, width, height)) => (
            floor_i32(display_x + x, "capture x")?,
            floor_i32(display_y + y, "capture y")?,
            ceil_i32(display_x + x + width.max(1.0), "capture right")?,
            ceil_i32(display_y + y + height.max(1.0), "capture bottom")?,
        ),
        None => (display_left, display_top, display_right, display_bottom),
    };

    let left = raw_left.clamp(display_left, display_right - 1);
    let top = raw_top.clamp(display_top, display_bottom - 1);
    let right = raw_right.clamp(left + 1, display_right);
    let bottom = raw_bottom.clamp(top + 1, display_bottom);

    Ok((left, top, (right - left) as u32, (bottom - top) as u32))
}

pub(super) fn validate_root_rect(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    root_width: u16,
    root_height: u16,
) -> anyhow::Result<(i16, i16, u16, u16)> {
    let x = i16::try_from(x).map_err(|_| anyhow!("X11 capture x offset {x} out of range"))?;
    let y = i16::try_from(y).map_err(|_| anyhow!("X11 capture y offset {y} out of range"))?;
    let width =
        u16::try_from(width).map_err(|_| anyhow!("X11 capture width {width} out of range"))?;
    let height =
        u16::try_from(height).map_err(|_| anyhow!("X11 capture height {height} out of range"))?;

    if x < 0
        || y < 0
        || width == 0
        || height == 0
        || i32::from(x) + i32::from(width) > i32::from(root_width)
        || i32::from(y) + i32::from(height) > i32::from(root_height)
    {
        bail!(
            "X11 capture rect ({x}, {y}, {width}x{height}) exceeds root ({root_width}x{root_height})"
        );
    }

    Ok((x, y, width, height))
}

fn shm_disabled_by_env_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(target_os = "linux")]
mod os {
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use anyhow::{Context as _, anyhow, bail};
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;
    use scap_targets::{Display, DisplayId};
    use x11rb::connection::{Connection as _, RequestConnection as _};
    use x11rb::protocol::shm::{self, ConnectionExt as _};
    use x11rb::protocol::xproto::{ConnectionExt as _, Drawable, ImageFormat, ImageOrder};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    use super::{
        X11PixelFormat, shm_disabled_by_env_value, validate_root_rect, x11_capture_rect,
        x11_image_size, x11_image_stride,
    };
    use crate::scroll_stitch::Frame;
    use crate::scrolling_capture::persistent::InitError;

    const DISABLE_SHM_ENV: &str = "CAP_X11_DISABLE_SHM";
    const GEOMETRY_RECHECK_INTERVAL: Duration = Duration::from_millis(250);

    fn shm_disabled_by_env() -> bool {
        std::env::var(DISABLE_SHM_ENV).is_ok_and(|value| shm_disabled_by_env_value(&value))
    }

    struct SysvShm {
        shmid: i32,
        addr: NonNull<u8>,
        size: usize,
        removed: bool,
    }

    // SAFETY: `SysvShm` exclusively owns its SysV attachment and is only read
    // while `X11Grabber` holds `&mut self` after `shm_get_image` completes.
    unsafe impl Send for SysvShm {}

    impl SysvShm {
        fn new(size: usize) -> anyhow::Result<Self> {
            if size == 0 {
                bail!("X11 shared-memory segment size must be non-zero");
            }
            // SAFETY: `shmget` has no pointer preconditions; errors return < 0.
            let shmid = unsafe { libc::shmget(libc::IPC_PRIVATE, size, libc::IPC_CREAT | 0o600) };
            if shmid < 0 {
                return Err(std::io::Error::last_os_error()).context("shmget");
            }
            // SAFETY: `shmid` was just allocated; null lets the kernel pick an address.
            let raw = unsafe { libc::shmat(shmid, std::ptr::null(), 0) };
            if raw as isize == -1 {
                let error = std::io::Error::last_os_error();
                // SAFETY: removing our unattached segment on failure.
                unsafe {
                    libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
                }
                return Err(error).context("shmat");
            }
            let Some(addr) = NonNull::new(raw.cast::<u8>()) else {
                // SAFETY: removing and detaching on unexpected null pointer.
                unsafe {
                    libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
                    libc::shmdt(raw);
                }
                bail!("shmat returned null");
            };
            Ok(Self {
                shmid,
                addr,
                size,
                removed: false,
            })
        }

        fn mark_removed(&mut self) -> anyhow::Result<()> {
            if self.removed {
                return Ok(());
            }
            // SAFETY: `shmid` is owned by this mapping; `IPC_RMID` takes no buffer.
            if unsafe { libc::shmctl(self.shmid, libc::IPC_RMID, std::ptr::null_mut()) } != 0 {
                return Err(std::io::Error::last_os_error()).context("shmctl(IPC_RMID)");
            }
            self.removed = true;
            Ok(())
        }

        fn bytes(&self) -> &[u8] {
            // SAFETY: `addr` stays mapped for `self.size` bytes until `Drop`,
            // and the X server only writes while servicing `shm_get_image`.
            unsafe { std::slice::from_raw_parts(self.addr.as_ptr(), self.size) }
        }
    }

    impl Drop for SysvShm {
        fn drop(&mut self) {
            if let Err(error) = self.mark_removed() {
                tracing::warn!(%error, shmid = self.shmid, "failed to remove X11 shared memory");
            }
            // SAFETY: `addr` came from a successful `shmat` and detaches once here.
            if unsafe { libc::shmdt(self.addr.as_ptr().cast()) } != 0 {
                tracing::warn!(
                    error = %std::io::Error::last_os_error(),
                    shmid = self.shmid,
                    "failed to detach X11 shared memory"
                );
            }
        }
    }

    struct ShmBuffer {
        conn: Arc<RustConnection>,
        seg: shm::Seg,
        mapping: SysvShm,
    }

    impl ShmBuffer {
        fn new(conn: &Arc<RustConnection>, size: usize) -> anyhow::Result<Self> {
            if conn
                .extension_information(shm::X11_EXTENSION_NAME)
                .context("query MIT-SHM extension")?
                .is_none()
            {
                bail!("MIT-SHM extension is not available");
            }
            let version = conn
                .shm_query_version()
                .context("request MIT-SHM version")?
                .reply()
                .context("read MIT-SHM version")?;
            if (version.major_version, version.minor_version) < (1, 1) {
                bail!(
                    "MIT-SHM {}.{} is too old",
                    version.major_version,
                    version.minor_version
                );
            }
            let mapping = SysvShm::new(size)?;
            let shmid = u32::try_from(mapping.shmid)
                .map_err(|_| anyhow!("invalid shmid {}", mapping.shmid))?;
            let seg = conn.generate_id().context("allocate MIT-SHM segment id")?;
            conn.shm_attach(seg, shmid, false)
                .context("request MIT-SHM attach")?
                .check()
                .context("X server could not attach shared memory")?;
            let mut buffer = Self {
                conn: Arc::clone(conn),
                seg,
                mapping,
            };
            // Mark IPC_RMID right after the server attaches so even SIGKILL
            // leaks zero SysV shared-memory segments.
            buffer.mapping.mark_removed()?;
            Ok(buffer)
        }

        fn get_image(
            &mut self,
            drawable: Drawable,
            expected_depth: u8,
            x: i16,
            y: i16,
            width: u16,
            height: u16,
        ) -> anyhow::Result<&[u8]> {
            let reply = self
                .conn
                .shm_get_image(
                    drawable,
                    x,
                    y,
                    width,
                    height,
                    u32::MAX,
                    ImageFormat::Z_PIXMAP.into(),
                    self.seg,
                    0,
                )
                .context("request X11 MIT-SHM image")?
                .reply()
                .context("read X11 MIT-SHM image")?;
            if reply.depth != expected_depth {
                bail!(
                    "X11 MIT-SHM depth {} did not match expected {}",
                    reply.depth,
                    expected_depth
                );
            }
            let written = usize::try_from(reply.size).unwrap_or(usize::MAX);
            if written > self.mapping.size {
                bail!(
                    "X11 MIT-SHM image of {written} bytes overflows {} byte segment",
                    self.mapping.size
                );
            }
            Ok(&self.mapping.bytes()[..written])
        }
    }

    impl Drop for ShmBuffer {
        fn drop(&mut self) {
            if let Ok(cookie) = self.conn.shm_detach(self.seg) {
                cookie.ignore_error();
            }
            // Wait for the server to finish detaching before `SysvShm::drop` runs `shmdt`.
            let _ = self.conn.sync();
        }
    }

    enum X11Backend {
        Shm(ShmBuffer),
        GetImage,
    }

    /// The monitor a session started on. Its display ID is a position in the
    /// RandR list and can name another monitor once one is unplugged.
    pub struct MonitorPin {
        id: DisplayId,
        monitor: Option<u32>,
    }

    impl MonitorPin {
        pub fn new(id: &DisplayId) -> Self {
            Self {
                id: id.clone(),
                monitor: Display::from_id(id)
                    .and_then(|display| display.raw_handle().x11_monitor()),
            }
        }

        fn display(&self) -> Option<Display> {
            match self.monitor {
                Some(monitor) => Display::list()
                    .into_iter()
                    .find(|display| display.raw_handle().x11_monitor() == Some(monitor)),
                None => Display::from_id(&self.id),
            }
        }

        /// `target` under the ID its monitor has now, or `None` once the
        /// monitor is gone.
        pub fn target(&self, target: &ScreenCaptureTarget) -> Option<ScreenCaptureTarget> {
            let id = self.display()?.id();
            Some(match target {
                ScreenCaptureTarget::Area { bounds, .. } => ScreenCaptureTarget::Area {
                    screen: id,
                    bounds: *bounds,
                },
                ScreenCaptureTarget::Display { .. } => ScreenCaptureTarget::Display { id },
                other => other.clone(),
            })
        }
    }

    pub struct X11Grabber {
        conn: Arc<RustConnection>,
        pin: Arc<MonitorPin>,
        display_geometry: (f64, f64, f64, f64),
        last_geometry_check: Instant,
        root: Drawable,
        depth: u8,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        stride: usize,
        pixel_format: X11PixelFormat,
        backend: X11Backend,
    }

    impl X11Grabber {
        pub fn new(target: &ScreenCaptureTarget, pin: &Arc<MonitorPin>) -> Result<Self, InitError> {
            let crop = match target {
                ScreenCaptureTarget::Area { bounds, .. } => Some((
                    bounds.position().x(),
                    bounds.position().y(),
                    bounds.size().width(),
                    bounds.size().height(),
                )),
                ScreenCaptureTarget::Display { .. } => None,
                _ => {
                    return Err(InitError::Permanent(anyhow!(
                        "persistent X11 grabber supports display and area targets only"
                    )));
                }
            };

            let display = pin
                .display()
                .ok_or_else(|| InitError::Transient(anyhow!("X11 display not found")))?;
            let position = display
                .raw_handle()
                .physical_position()
                .ok_or_else(|| InitError::Transient(anyhow!("X11 display position unavailable")))?;
            let size = display
                .physical_size()
                .ok_or_else(|| InitError::Transient(anyhow!("X11 display size unavailable")))?;

            let display_geometry = (position.x(), position.y(), size.width(), size.height());
            let (rect_x, rect_y, rect_w, rect_h) = x11_capture_rect(
                position.x(),
                position.y(),
                size.width(),
                size.height(),
                crop,
            )
            .map_err(InitError::Transient)?;

            let display_name = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string());
            let (conn, screen_num) =
                x11rb::connect(Some(display_name.as_str())).map_err(|error| {
                    InitError::Transient(
                        anyhow!(error).context(format!("connect to X11 display {display_name}")),
                    )
                })?;

            let setup = conn.setup();
            let screen = setup.roots.get(screen_num).ok_or_else(|| {
                InitError::Transient(anyhow!("X11 screen {screen_num} not found"))
            })?;
            let root = screen.root;

            let (x, y, width, height) = validate_root_rect(
                rect_x,
                rect_y,
                rect_w,
                rect_h,
                screen.width_in_pixels,
                screen.height_in_pixels,
            )
            .map_err(InitError::Transient)?;

            let (depth, visual) = screen
                .allowed_depths
                .iter()
                .find_map(|depth| {
                    depth
                        .visuals
                        .iter()
                        .find(|visual| visual.visual_id == screen.root_visual)
                        .map(|visual| (depth.depth, visual))
                })
                .ok_or_else(|| {
                    InitError::Permanent(anyhow!(
                        "X11 root visual {} not found",
                        screen.root_visual
                    ))
                })?;

            let (bits_per_pixel, scanline_pad) = setup
                .pixmap_formats
                .iter()
                .find(|format| format.depth == depth)
                .map(|format| (format.bits_per_pixel, format.scanline_pad))
                .ok_or_else(|| {
                    InitError::Permanent(anyhow!("X11 pixmap format for depth {depth} not found"))
                })?;

            let pixel_format = X11PixelFormat::from_visual(
                setup.image_byte_order == ImageOrder::MSB_FIRST,
                bits_per_pixel,
                visual.red_mask,
                visual.green_mask,
                visual.blue_mask,
            )
            .map_err(InitError::Permanent)?;

            let stride =
                x11_image_stride(width, bits_per_pixel, scanline_pad).ok_or_else(|| {
                    InitError::Permanent(anyhow!(
                        "invalid X11 stride for width={width} bpp={bits_per_pixel} pad={scanline_pad}"
                    ))
                })?;
            let image_size =
                x11_image_size(width, height, bits_per_pixel, scanline_pad).ok_or_else(|| {
                    InitError::Permanent(anyhow!(
                        "invalid X11 image size for {width}x{height} bpp={bits_per_pixel} pad={scanline_pad}"
                    ))
                })?;

            let conn = Arc::new(conn);
            let backend = if shm_disabled_by_env() {
                tracing::info!(
                    "scrolling capture X11 MIT-SHM disabled by {DISABLE_SHM_ENV}, using persistent GetImage"
                );
                X11Backend::GetImage
            } else {
                match ShmBuffer::new(&conn, image_size) {
                    Ok(shm) => {
                        tracing::info!(
                            width,
                            height,
                            bytes = image_size,
                            "scrolling capture using persistent X11 MIT-SHM"
                        );
                        X11Backend::Shm(shm)
                    }
                    Err(error) => {
                        tracing::info!(
                            error = %format!("{error:#}"),
                            "scrolling capture X11 MIT-SHM unavailable, using persistent GetImage"
                        );
                        X11Backend::GetImage
                    }
                }
            };

            Ok(Self {
                conn,
                pin: Arc::clone(pin),
                display_geometry,
                last_geometry_check: Instant::now(),
                root,
                depth,
                x,
                y,
                width,
                height,
                stride,
                pixel_format,
                backend,
            })
        }

        fn ensure_display_unchanged(&mut self) -> anyhow::Result<()> {
            let now = Instant::now();
            if now.saturating_duration_since(self.last_geometry_check) < GEOMETRY_RECHECK_INTERVAL {
                return Ok(());
            }
            self.last_geometry_check = now;
            let current = self.pin.display().and_then(|display| {
                let position = display.raw_handle().physical_position()?;
                let size = display.physical_size()?;
                Some((position.x(), position.y(), size.width(), size.height()))
            });
            if current != Some(self.display_geometry) {
                bail!("X11 display geometry changed during scrolling capture");
            }
            Ok(())
        }

        pub fn grab(&mut self) -> anyhow::Result<Frame> {
            self.ensure_display_unchanged()?;
            if let X11Backend::Shm(shm) = &mut self.backend {
                let shm_result = shm
                    .get_image(
                        self.root,
                        self.depth,
                        self.x,
                        self.y,
                        self.width,
                        self.height,
                    )
                    .and_then(|bytes| {
                        self.pixel_format
                            .to_opaque_rgba(
                                bytes,
                                usize::from(self.width),
                                usize::from(self.height),
                                self.stride,
                            )
                            .ok_or_else(|| {
                                anyhow!(
                                    "X11 MIT-SHM buffer too short ({} bytes for {}x{}, stride {})",
                                    bytes.len(),
                                    self.width,
                                    self.height,
                                    self.stride
                                )
                            })
                    })
                    .and_then(|rgba| {
                        Frame::new(u32::from(self.width), u32::from(self.height), rgba)
                            .ok_or_else(|| anyhow!("invalid X11 frame dimensions"))
                    });

                match shm_result {
                    Ok(frame) => return Ok(frame),
                    Err(shm_error) => {
                        // Only drop MIT-SHM if GetImage succeeds for the same frame;
                        // if both fail, the connection or root geometry changed.
                        let frame = self.grab_get_image()?;
                        tracing::warn!(
                            error = %format!("{shm_error:#}"),
                            "scrolling capture X11 MIT-SHM failed, switching to persistent GetImage"
                        );
                        self.backend = X11Backend::GetImage;
                        return Ok(frame);
                    }
                }
            }

            self.grab_get_image()
        }

        fn grab_get_image(&self) -> anyhow::Result<Frame> {
            let reply = self
                .conn
                .get_image(
                    ImageFormat::Z_PIXMAP,
                    self.root,
                    self.x,
                    self.y,
                    self.width,
                    self.height,
                    u32::MAX,
                )
                .context("request X11 image")?
                .reply()
                .context("read X11 image")?;
            if reply.depth != self.depth {
                bail!(
                    "X11 GetImage depth {} did not match expected {}",
                    reply.depth,
                    self.depth
                );
            }
            let rgba = self
                .pixel_format
                .to_opaque_rgba(
                    &reply.data,
                    usize::from(self.width),
                    usize::from(self.height),
                    self.stride,
                )
                .ok_or_else(|| {
                    anyhow!(
                        "X11 image buffer too short ({} bytes for {}x{}, stride {})",
                        reply.data.len(),
                        self.width,
                        self.height,
                        self.stride
                    )
                })?;
            Frame::new(u32::from(self.width), u32::from(self.height), rgba)
                .ok_or_else(|| anyhow!("invalid X11 frame dimensions"))
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use os::{MonitorPin, X11Grabber};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_common_x11_visual_channel_layouts() {
        let bgrx_le =
            X11PixelFormat::from_visual(false, 32, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff).unwrap();
        assert_eq!(
            bgrx_le.to_opaque_rgba(&[10, 20, 30, 0, 40, 50, 60, 128], 2, 1, 8),
            Some(vec![30, 20, 10, 255, 60, 50, 40, 255])
        );

        let rgbx_le =
            X11PixelFormat::from_visual(false, 32, 0x0000_00ff, 0x0000_ff00, 0x00ff_0000).unwrap();
        assert_eq!(
            rgbx_le.to_opaque_rgba(&[30, 20, 10, 99], 1, 1, 4),
            Some(vec![30, 20, 10, 255])
        );

        let xrgb_be =
            X11PixelFormat::from_visual(true, 32, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff).unwrap();
        assert_eq!(
            xrgb_be.to_opaque_rgba(&[0, 30, 20, 10], 1, 1, 4),
            Some(vec![30, 20, 10, 255])
        );

        let xbgr_le =
            X11PixelFormat::from_visual(false, 32, 0x0000_ff00, 0x00ff_0000, 0xff00_0000).unwrap();
        assert_eq!(
            xbgr_le.to_opaque_rgba(&[0, 30, 20, 10], 1, 1, 4),
            Some(vec![30, 20, 10, 255])
        );

        let bgr24_le =
            X11PixelFormat::from_visual(false, 24, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff).unwrap();
        let padded_24 = [
            10, 20, 30, 40, 50, 60, 0, 0, 70, 80, 90, 100, 110, 120, 0, 0,
        ];
        assert_eq!(
            bgr24_le.to_opaque_rgba(&padded_24, 2, 2, 8),
            Some(vec![
                30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 120, 110, 100, 255,
            ])
        );

        let rgb24_be =
            X11PixelFormat::from_visual(true, 24, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff).unwrap();
        assert_eq!(
            rgb24_be.to_opaque_rgba(&[30, 20, 10], 1, 1, 3),
            Some(vec![30, 20, 10, 255])
        );
    }

    #[test]
    fn rejects_unsupported_x11_visuals_and_short_buffers() {
        assert!(X11PixelFormat::from_visual(false, 16, 0xf800, 0x07e0, 0x001f).is_err());
        assert!(
            X11PixelFormat::from_visual(false, 24, 0xff00_0000, 0x0000_ff00, 0x0000_00ff).is_err()
        );
        assert!(
            X11PixelFormat::from_visual(false, 32, 0x00ff_0000, 0x00ff_0000, 0x0000_00ff).is_err()
        );

        let rgbx =
            X11PixelFormat::from_visual(false, 32, 0x0000_00ff, 0x0000_ff00, 0x00ff_0000).unwrap();
        assert_eq!(rgbx.to_opaque_rgba(&[1, 2, 3], 1, 1, 4), None);
        assert_eq!(rgbx.to_opaque_rgba(&[1, 2, 3, 4], 0, 1, 4), None);
        assert_eq!(rgbx.to_opaque_rgba(&[1, 2, 3, 4], 1, 0, 4), None);
        assert_eq!(rgbx.to_opaque_rgba(&[1, 2, 3, 4], 1, 1, 3), None);
    }

    #[test]
    fn computes_x11_scanline_stride_and_shm_size() {
        assert_eq!(x11_image_stride(1920, 32, 32), Some(7680));
        assert_eq!(x11_image_stride(1, 32, 32), Some(4));
        assert_eq!(x11_image_stride(3, 24, 32), Some(12));
        assert_eq!(x11_image_stride(2, 24, 32), Some(8));
        assert_eq!(x11_image_stride(5, 24, 8), Some(15));
        assert_eq!(x11_image_stride(10, 0, 32), None);
        assert_eq!(x11_image_stride(10, 32, 0), None);
        assert_eq!(x11_image_stride(10, 32, 12), None);

        assert_eq!(x11_image_size(1920, 1080, 32, 32), Some(1920 * 1080 * 4));
        assert_eq!(x11_image_size(3, 7, 24, 32), Some(12 * 7));
    }

    #[test]
    fn clamps_x11_capture_rect_with_multi_monitor_offsets_and_odd_sizes() {
        assert_eq!(
            x11_capture_rect(
                1920.0,
                0.0,
                2560.0,
                1440.0,
                Some((100.0, 200.0, 801.0, 603.0))
            )
            .unwrap(),
            (2020, 200, 801, 603)
        );
        assert_eq!(
            x11_capture_rect(
                1920.0,
                100.0,
                1000.0,
                800.0,
                Some((-50.0, 750.0, 1200.0, 200.0))
            )
            .unwrap(),
            (1920, 850, 1000, 50)
        );
        assert_eq!(
            x11_capture_rect(0.0, 0.0, 321.0, 241.0, None).unwrap(),
            (0, 0, 321, 241)
        );
        assert!(x11_capture_rect(f64::NAN, 0.0, 100.0, 100.0, None).is_err());
    }

    #[test]
    fn validates_rect_against_root_window_bounds() {
        assert_eq!(
            validate_root_rect(1920, 0, 800, 600, 3840, 1080).unwrap(),
            (1920, 0, 800, 600)
        );
        assert!(validate_root_rect(-1, 0, 100, 100, 1920, 1080).is_err());
        assert!(validate_root_rect(1900, 0, 100, 100, 1920, 1080).is_err());
        assert!(validate_root_rect(0, 1000, 100, 100, 1920, 1080).is_err());
        assert!(validate_root_rect(0, 0, 0, 100, 1920, 1080).is_err());
    }

    #[test]
    fn parses_shm_disable_env_values() {
        for (value, expected) in [
            ("1", true),
            ("true", true),
            (" YES ", true),
            ("on", true),
            ("0", false),
            ("", false),
            ("false", false),
        ] {
            assert_eq!(shm_disabled_by_env_value(value), expected, "{value:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_capture_rect_matches_cap_recording_x11_screenshot_rect() {
        for (dx, dy, dw, dh, crop) in [
            (0.0, 0.0, 1920.0, 1080.0, Some((11.0, 13.0, 101.0, 99.0))),
            (
                1920.0,
                0.0,
                2560.0,
                1440.0,
                Some((302.0, 200.0, 600.0, 402.0)),
            ),
            (0.0, 0.0, 321.0, 241.0, None),
            (100.0, 50.0, 800.0, 600.0, Some((-20.0, 590.0, 900.0, 50.0))),
        ] {
            assert_eq!(
                x11_capture_rect(dx, dy, dw, dh, crop).unwrap(),
                cap_recording::sources::screen_capture::x11_screenshot_rect(dx, dy, dw, dh, crop)
                    .unwrap()
            );
        }
    }
}
