use crate::RecordingStartGate;
use cap_cursor_capture::CursorCropBounds;
use cap_cursor_info::CursorShape;
use cap_project::{CursorClickEvent, CursorMoveEvent, KeyPressEvent, KeyboardEvents, XY};
use cap_timestamp::Timestamps;
use futures::{FutureExt, future::Shared};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};
use tokio::sync::oneshot;
use tokio_util::sync::{CancellationToken, DropGuard};

#[cfg(target_os = "linux")]
mod keyboard_privacy;
#[cfg(target_os = "linux")]
pub use keyboard_privacy::{HiddenKeyboardInput, hide_keyboard_input};
#[cfg(target_os = "linux")]
pub mod wayland;

/// Maximum in-memory cursor move events buffered before incremental disk flush.
/// Prevents unbounded Vec growth (5GB+ RSS on 2min+ high-DPI recordings).
const MAX_IN_MEMORY_CURSOR_MOVES: usize = 4_096;
/// Minimum Euclidean distance (in normalized coordinates) required to record a redundant cursor move.
const MIN_CURSOR_MOVE_DELTA_SQ: f64 = 1e-7;

#[derive(Clone)]
pub struct Cursor {
    pub file_name: String,
    pub id: u32,
    pub hotspot: XY<f64>,
    pub shape: Option<CursorShape>,
}

pub type Cursors = HashMap<u64, Cursor>;

#[derive(Clone)]
pub struct CursorActorResponse {
    pub cursors: Cursors,
    pub next_cursor_id: u32,
    pub moves: Vec<CursorMoveEvent>,
    pub clicks: Vec<CursorClickEvent>,
    pub keyboard_presses: Vec<KeyPressEvent>,
}

impl CursorActorResponse {
    #[inline]
    pub fn push_move_deduped(
        &mut self,
        ev: CursorMoveEvent,
        last_flushed: Option<&CursorMoveEvent>,
    ) {
        if let Some(last) = self.moves.last().or(last_flushed) {
            let dx = ev.x - last.x;
            let dy = ev.y - last.y;
            if last.cursor_id == ev.cursor_id && (dx * dx + dy * dy) < MIN_CURSOR_MOVE_DELTA_SQ {
                return;
            }
        }
        self.moves.push(ev);
    }
}

pub struct CursorActor {
    stop: Option<DropGuard>,
    stop_wakeup: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub rx: Shared<oneshot::Receiver<CursorActorResponse>>,
}

#[derive(Clone)]
pub struct IncrementalCaptureOutputs {
    pub cursor: Option<PathBuf>,
    pub keyboard: Option<PathBuf>,
}

pub struct CursorCaptureTarget {
    pub crop_bounds: CursorCropBounds,
    pub limit_to_target: bool,
    pub display: scap_targets::Display,
    pub window: Option<scap_targets::WindowId>,
    /// The size of the frames the screen capture writes. A window-only
    /// capture keeps it when the window is resized, so the cursor is placed
    /// against it rather than against the window alone.
    pub frame_size: Option<(u32, u32)>,
}

#[derive(Default)]
struct CursorBoundary {
    outside: bool,
    pressed: Vec<u8>,
}

impl CursorBoundary {
    /// `last_flushed` is the latest move already drained to the incremental
    /// cursor file, used when `response.moves` was emptied by a flush.
    fn includes(
        &mut self,
        position: Option<(f64, f64)>,
        time_ms: f64,
        response: &mut CursorActorResponse,
        last_flushed: Option<&CursorMoveEvent>,
    ) -> bool {
        if position.is_some_and(|(x, y)| (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y)) {
            self.outside = false;
            return true;
        }
        if !std::mem::replace(&mut self.outside, true) {
            // End any drag and hide the last cursor without recording where it went.
            let cursor_id = response
                .moves
                .last()
                .or(last_flushed)
                .map(|event| event.cursor_id.clone())
                .unwrap_or_default();
            for cursor_num in self.pressed.drain(..) {
                response.clicks.push(CursorClickEvent {
                    down: false,
                    active_modifiers: vec![],
                    cursor_num,
                    cursor_id: cursor_id.clone(),
                    time_ms,
                });
            }
            let (x, y) = CursorMoveEvent::HIDDEN_POSITION;
            response.moves.push(CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id,
                time_ms,
                x,
                y,
            });
        }
        false
    }

    fn accept_button_change(&mut self, button: u8, down: bool) -> bool {
        if down {
            self.pressed.push(button);
            true
        } else if let Some(index) = self.pressed.iter().position(|&b| b == button) {
            self.pressed.swap_remove(index);
            true
        } else {
            false
        }
    }
}

/// `frame_aspect` is the shape of the recording's frame, width over height.
#[cfg(target_os = "macos")]
fn macos_window_crop(
    window: &scap_targets::WindowId,
    display: &scap_targets::Display,
    frame_aspect: Option<f64>,
) -> Option<CursorCropBounds> {
    use crate::sources::screen_capture::window_frame_bounds;
    use scap_targets::bounds::{LogicalBounds, LogicalPosition};

    let window_bounds = scap_targets::Window::from_id_direct(window)?
        .raw_handle()
        .logical_bounds()?;
    let display_position = display.raw_handle().logical_position();
    let bounds = LogicalBounds::new(
        LogicalPosition::new(
            window_bounds.position().x() - display_position.x(),
            window_bounds.position().y() - display_position.y(),
        ),
        window_bounds.size(),
    );
    let frame = match frame_aspect {
        Some(aspect) => window_frame_bounds(bounds, aspect),
        None => bounds,
    };
    Some(CursorCropBounds::new_macos(frame))
}

#[cfg(windows)]
fn windows_window_crop(
    window: &scap_targets::WindowId,
    display: &scap_targets::Display,
) -> Option<CursorCropBounds> {
    let window_bounds = scap_targets::Window::from_id_direct(window)?
        .raw_handle()
        .physical_bounds()?;
    let display_bounds = display.raw_handle().physical_bounds()?;
    Some(window_crop_on_display(window_bounds, display_bounds))
}

#[cfg(windows)]
fn window_crop_on_display(
    window_bounds: scap_targets::bounds::PhysicalBounds,
    display_bounds: scap_targets::bounds::PhysicalBounds,
) -> CursorCropBounds {
    use scap_targets::bounds::{PhysicalBounds, PhysicalPosition};

    CursorCropBounds::new_windows(PhysicalBounds::new(
        PhysicalPosition::new(
            window_bounds.position().x() - display_bounds.position().x(),
            window_bounds.position().y() - display_bounds.position().y(),
        ),
        window_bounds.size(),
    ))
}

#[cfg(target_os = "linux")]
struct X11WindowCursor {
    connection: x11rb::rust_connection::RustConnection,
    window: u32,
}

#[cfg(target_os = "linux")]
impl X11WindowCursor {
    fn new(id: &scap_targets::WindowId) -> anyhow::Result<Self> {
        let (connection, _) = x11rb::connect(None)?;
        Ok(Self {
            connection,
            window: id.to_string().parse()?,
        })
    }

    fn position(&self) -> Option<(f64, f64)> {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let geometry = self
            .connection
            .get_geometry(self.window)
            .ok()?
            .reply()
            .ok()?;
        let pointer = self
            .connection
            .query_pointer(self.window)
            .ok()?
            .reply()
            .ok()?;
        if !pointer.same_screen {
            return None;
        }
        normalized_window_cursor(
            pointer.win_x,
            pointer.win_y,
            geometry.width,
            geometry.height,
        )
    }
}

#[cfg(target_os = "linux")]
fn normalized_window_cursor(x: i16, y: i16, width: u16, height: u16) -> Option<(f64, f64)> {
    (width != 0 && height != 0).then(|| {
        (
            f64::from(x) / f64::from(width),
            f64::from(y) / f64::from(height),
        )
    })
}

#[cfg(all(test, windows))]
mod windows_window_cursor_tests {
    use super::window_crop_on_display;
    use scap_targets::bounds::{PhysicalBounds, PhysicalPosition, PhysicalSize};

    fn bounds(x: f64, y: f64, width: f64, height: f64) -> PhysicalBounds {
        PhysicalBounds::new(
            PhysicalPosition::new(x, y),
            PhysicalSize::new(width, height),
        )
    }

    #[test]
    fn the_cursor_crop_follows_the_window_when_it_moves() {
        let display = bounds(-1920.0, 0.0, 1920.0, 1080.0);
        let started = window_crop_on_display(bounds(-1720.0, 200.0, 800.0, 600.0), display);
        let moved = window_crop_on_display(bounds(-1320.0, 350.0, 800.0, 600.0), display);

        assert_ne!(started, moved);
        assert_eq!(
            moved,
            cap_cursor_capture::CursorCropBounds::new_windows(bounds(600.0, 350.0, 800.0, 600.0))
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod window_cursor_tests {
    use super::normalized_window_cursor;

    #[test]
    fn window_local_cursor_coordinates_follow_resized_content() {
        assert_eq!(
            normalized_window_cursor(300, 150, 600, 300),
            Some((0.5, 0.5))
        );
        assert_eq!(
            normalized_window_cursor(300, 150, 1200, 600),
            Some((0.25, 0.25))
        );
        assert_eq!(
            normalized_window_cursor(-60, 330, 600, 300),
            Some((-0.1, 1.1))
        );
    }

    #[test]
    fn empty_windows_cannot_produce_cursor_coordinates() {
        assert_eq!(normalized_window_cursor(1, 1, 0, 300), None);
        assert_eq!(normalized_window_cursor(1, 1, 600, 0), None);
    }
}

impl CursorActor {
    pub fn stop(&mut self) {
        drop(self.stop.take());
        if let Some(stop_wakeup) = self.stop_wakeup.take() {
            let _ = stop_wakeup.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const CURSOR_FLUSH_INTERVAL_SECS: u64 = 5;
/// Input is polled every 16 ms, so the recorder sees a stop request within
/// one poll of it.
#[cfg(windows)]
const STOP_CUT_INPUT_TOLERANCE: std::time::Duration = std::time::Duration::from_millis(16);

/// The stop time the closing still-shape move is stamped with: never past
/// the stop request plus one poll, however late the recorder stopped.
#[cfg(windows)]
fn input_stop_instant(
    stop_cut: Option<&crate::output_pipeline::StopCut>,
    stopped_at: Instant,
) -> Instant {
    stop_cut.map_or(stopped_at, |cut| {
        cut.limit(stopped_at, STOP_CUT_INPUT_TOLERANCE)
    })
}
/// How often the cursor image is checked while the pointer is still. Apps
/// change the cursor under a resting pointer (a link under it, a loading
/// state, a text field gaining focus); without a check the recording keeps
/// the old shape until the pointer next moves.
const STATIONARY_SHAPE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(33);
/// Each check asks the window server for the current cursor (~0.2 ms), so a
/// pointer left resting for long keeps checking at a slower pace. Shape
/// changes under a still pointer mostly land right after it stops or right
/// after another shape change, and both restart the fast interval.
const STATIONARY_SHAPE_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
const SETTLED_SHAPE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(target_os = "linux")]
fn prefers_wayland_portal_cursor() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }

    std::env::var_os("DISPLAY").is_none()
        || std::env::var("XDG_SESSION_TYPE")
            .is_ok_and(|session| session.eq_ignore_ascii_case("wayland"))
}

/// Replaces `path` with `parts` through a temporary file and a rename, so a
/// crash or kill mid-write leaves the previous complete file for recovery. A
/// refused rename, such as a reader holding the file open on Windows, falls
/// back to writing in place as before.
pub(crate) fn write_atomically(path: &Path, parts: &[&[u8]]) -> std::io::Result<()> {
    use std::io::Write;

    let write = |path: &Path| {
        let mut file = std::fs::File::create(path)?;
        parts.iter().try_for_each(|part| file.write_all(part))
    };
    let mut temp_path = path.as_os_str().to_owned();
    temp_path.push(".tmp");
    let temp_path = PathBuf::from(temp_path);
    if let Err(error) = write(&temp_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    std::fs::rename(&temp_path, path).or_else(|error| {
        let _ = std::fs::remove_file(&temp_path);
        tracing::warn!(path = %path.display(), %error, "Atomic replace failed, writing in place");
        write(path)
    })
}

/// Events recorded since the previous periodic flush.
#[derive(Default)]
struct IncrementalDelta {
    moves: Vec<CursorMoveEvent>,
    clicks: Vec<CursorClickEvent>,
    keyboard_presses: Vec<KeyPressEvent>,
}

/// Drains buffered events from `CursorActorResponse` into each incremental
/// delta and tracks the trailing flushed cursor moves so deduplication,
/// final still-pointer shape confirmation, and in-memory bounds hold across flushes.
/// The last flushed event of each key is kept too, so a key that was pressed
/// before a flush can still be released after it.
#[derive(Default)]
struct FlushedEvents {
    prev_move: Option<CursorMoveEvent>,
    last_move: Option<CursorMoveEvent>,
    last_key_presses: HashMap<String, KeyPressEvent>,
}

impl FlushedEvents {
    fn take(
        &mut self,
        outputs: &IncrementalCaptureOutputs,
        response: &mut CursorActorResponse,
    ) -> IncrementalDelta {
        let mut delta = IncrementalDelta::default();
        if outputs.cursor.is_some() {
            match response.moves.as_slice() {
                [.., second_last, last] => {
                    self.prev_move = Some(second_last.clone());
                    self.last_move = Some(last.clone());
                }
                [only] => {
                    self.prev_move = self.last_move.take();
                    self.last_move = Some(only.clone());
                }
                [] => {}
            }
            delta.moves = std::mem::take(&mut response.moves);
            delta.clicks = std::mem::take(&mut response.clicks);
        }
        if outputs.keyboard.is_some() {
            delta.keyboard_presses = std::mem::take(&mut response.keyboard_presses);
            for press in &delta.keyboard_presses {
                self.last_key_presses
                    .insert(press.key_code.clone(), press.clone());
            }
        }
        delta
    }

    fn trailing_move_pair<'a>(
        &'a self,
        moves: &'a [CursorMoveEvent],
    ) -> Option<(&'a CursorMoveEvent, &'a CursorMoveEvent)> {
        match moves {
            [.., previous, last] => Some((previous, last)),
            [last] => self.last_move.as_ref().map(|previous| (previous, last)),
            [] => self.prev_move.as_ref().zip(self.last_move.as_ref()),
        }
    }
}

/// The incremental cursor and keyboard files, built up from deltas. Moves and
/// clicks are kept serialized, so a flush serializes only its new events and
/// writes the same compact JSON `serde_json::to_vec` gives for `CursorEvents`.
/// A file is rewritten only when it has new events or its last write failed.
struct IncrementalFiles {
    outputs: IncrementalCaptureOutputs,
    clicks_json: Vec<u8>,
    moves_json: Vec<u8>,
    keyboard: KeyboardEvents,
    cursor_pending: bool,
    keyboard_pending: bool,
}

impl IncrementalFiles {
    fn new(outputs: IncrementalCaptureOutputs) -> Self {
        Self {
            outputs,
            clicks_json: Vec::new(),
            moves_json: Vec::new(),
            keyboard: KeyboardEvents::default(),
            cursor_pending: true,
            keyboard_pending: true,
        }
    }

    fn append(&mut self, delta: IncrementalDelta) {
        if self.outputs.cursor.is_some() {
            self.cursor_pending |= !delta.moves.is_empty() || !delta.clicks.is_empty();
            for click in &delta.clicks {
                append_json(&mut self.clicks_json, click);
            }
            for event in &delta.moves {
                append_json(&mut self.moves_json, event);
            }
        }
        if self.outputs.keyboard.is_some() {
            self.keyboard_pending |= !delta.keyboard_presses.is_empty();
            self.keyboard.presses.extend(delta.keyboard_presses);
        }
    }

    fn write(&mut self) {
        if let Some(path) = &self.outputs.cursor
            && self.cursor_pending
        {
            let parts: [&[u8]; 5] = [
                b"{\"clicks\":[",
                &self.clicks_json,
                b"],\"moves\":[",
                &self.moves_json,
                b"]}",
            ];
            match write_atomically(path, &parts) {
                Ok(()) => self.cursor_pending = false,
                Err(e) => {
                    tracing::error!("Failed to write cursor data to {}: {}", path.display(), e)
                }
            }
        }
        if let Some(path) = &self.outputs.keyboard
            && self.keyboard_pending
        {
            match self
                .keyboard
                .to_bytes()
                .and_then(|bytes| write_atomically(path, &[&bytes]).map_err(|e| e.to_string()))
            {
                Ok(()) => self.keyboard_pending = false,
                Err(e) => {
                    tracing::error!("Failed to write keyboard data to {}: {}", path.display(), e)
                }
            }
        }
    }

    fn flush(&mut self, delta: IncrementalDelta) {
        self.append(delta);
        self.write();
    }

    fn take_unpersisted(&mut self) -> IncrementalDelta {
        let mut delta = IncrementalDelta::default();
        if self.outputs.cursor.is_some() && self.cursor_pending {
            let json = [
                b"{\"clicks\":[" as &[u8],
                &self.clicks_json,
                b"],\"moves\":[",
                &self.moves_json,
                b"]}",
            ]
            .concat();
            if let Ok(events) = serde_json::from_slice::<cap_project::CursorEvents>(&json) {
                delta.clicks = events.clicks;
                delta.moves = events.moves;
            }
        }
        if self.outputs.keyboard.is_some() && self.keyboard_pending {
            delta.keyboard_presses = std::mem::take(&mut self.keyboard.presses);
        }
        delta
    }
}

fn append_json(buffer: &mut Vec<u8>, event: &impl serde::Serialize) {
    let start = buffer.len();
    if start > 0 {
        buffer.push(b',');
    }
    if serde_json::to_writer(&mut *buffer, event).is_err() {
        buffer.truncate(start);
    }
}

enum WriterMessage {
    Image {
        path: PathBuf,
        image: image::RgbaImage,
    },
    Delta(IncrementalDelta),
}

/// Writes cursor images and the incremental cursor and keyboard files on a
/// separate thread so a slow or stalled output volume cannot pause input
/// sampling. The thread owns the accumulated files and receives only each
/// flush's new events; deltas that queue up behind a slow write are folded
/// into a single write. Cursor images that fail to save are retried, and any
/// still missing at the end are reported so the recorder can drop them,
/// matching the old inline behaviour of only registering images that reached
/// disk.
struct CursorFileWriter {
    tx: std::sync::mpsc::Sender<WriterMessage>,
    pending_deltas: Arc<AtomicUsize>,
    unpersisted: Arc<std::sync::Mutex<IncrementalDelta>>,
    thread: std::thread::JoinHandle<Vec<PathBuf>>,
}

const CURSOR_IMAGE_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

impl CursorFileWriter {
    fn spawn(outputs: IncrementalCaptureOutputs) -> std::io::Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<WriterMessage>();
        let pending_deltas = Arc::new(AtomicUsize::new(0));
        let pending = pending_deltas.clone();
        let unpersisted = Arc::new(std::sync::Mutex::new(IncrementalDelta::default()));
        let unpersisted_out = unpersisted.clone();
        let thread = std::thread::Builder::new()
            .name("cursor-writer".to_string())
            .spawn(move || {
                let mut files = IncrementalFiles::new(outputs);
                let mut failed_images: Vec<(PathBuf, image::RgbaImage)> = Vec::new();
                loop {
                    let message = if failed_images.is_empty() {
                        rx.recv().ok()
                    } else {
                        match rx.recv_timeout(CURSOR_IMAGE_RETRY_INTERVAL) {
                            Ok(message) => Some(message),
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    };
                    let had_failures = !failed_images.is_empty();
                    match message {
                        Some(WriterMessage::Image { path, image }) => {
                            if !save_cursor_image(&path, &image) {
                                failed_images.push((path, image));
                            }
                        }
                        Some(WriterMessage::Delta(delta)) => {
                            files.append(delta);
                            if pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                                files.write();
                            }
                        }
                        None if !had_failures => break,
                        None => {}
                    }
                    if had_failures {
                        failed_images.retain(|(path, image)| !save_cursor_image(path, image));
                    }
                }
                if files.cursor_pending || files.keyboard_pending {
                    files.write();
                    if let Ok(mut guard) = unpersisted_out.lock() {
                        *guard = files.take_unpersisted();
                    }
                }
                failed_images.retain(|(path, image)| !save_cursor_image(path, image));
                failed_images.into_iter().map(|(path, _)| path).collect()
            })?;
        Ok(Self {
            tx,
            pending_deltas,
            unpersisted,
            thread,
        })
    }

    fn save_image(&self, path: PathBuf, image: image::RgbaImage) -> bool {
        match self.tx.send(WriterMessage::Image { path, image }) {
            Ok(()) => true,
            Err(std::sync::mpsc::SendError(WriterMessage::Image { path, image })) => {
                save_cursor_image(&path, &image)
            }
            Err(_) => false,
        }
    }

    fn flush(&self, delta: IncrementalDelta) {
        self.pending_deltas.fetch_add(1, Ordering::AcqRel);
        let _ = self.tx.send(WriterMessage::Delta(delta));
    }

    fn finish(self, delta: Option<IncrementalDelta>) -> Vec<PathBuf> {
        if let Some(delta) = delta {
            self.flush(delta);
        }
        drop(self.tx);
        self.thread.join().unwrap_or_else(|_| {
            tracing::error!("Cursor writer thread panicked");
            Vec::new()
        })
    }
}

fn save_cursor_image(path: &Path, image: &image::RgbaImage) -> bool {
    match image.save(path) {
        Ok(()) => {
            tracing::info!(path = %path.display(), "Saved cursor image");
            true
        }
        Err(e) => {
            tracing::error!("Failed to save cursor image: {}", e);
            false
        }
    }
}

fn keycode_to_string(key: &device_query::Keycode) -> (String, String) {
    use device_query::Keycode;
    let (display, code) = match key {
        Keycode::Key0 => ("0", "Key0"),
        Keycode::Key1 => ("1", "Key1"),
        Keycode::Key2 => ("2", "Key2"),
        Keycode::Key3 => ("3", "Key3"),
        Keycode::Key4 => ("4", "Key4"),
        Keycode::Key5 => ("5", "Key5"),
        Keycode::Key6 => ("6", "Key6"),
        Keycode::Key7 => ("7", "Key7"),
        Keycode::Key8 => ("8", "Key8"),
        Keycode::Key9 => ("9", "Key9"),
        Keycode::A => ("a", "A"),
        Keycode::B => ("b", "B"),
        Keycode::C => ("c", "C"),
        Keycode::D => ("d", "D"),
        Keycode::E => ("e", "E"),
        Keycode::F => ("f", "F"),
        Keycode::G => ("g", "G"),
        Keycode::H => ("h", "H"),
        Keycode::I => ("i", "I"),
        Keycode::J => ("j", "J"),
        Keycode::K => ("k", "K"),
        Keycode::L => ("l", "L"),
        Keycode::M => ("m", "M"),
        Keycode::N => ("n", "N"),
        Keycode::O => ("o", "O"),
        Keycode::P => ("p", "P"),
        Keycode::Q => ("q", "Q"),
        Keycode::R => ("r", "R"),
        Keycode::S => ("s", "S"),
        Keycode::T => ("t", "T"),
        Keycode::U => ("u", "U"),
        Keycode::V => ("v", "V"),
        Keycode::W => ("w", "W"),
        Keycode::X => ("x", "X"),
        Keycode::Y => ("y", "Y"),
        Keycode::Z => ("z", "Z"),
        Keycode::F1 => ("F1", "F1"),
        Keycode::F2 => ("F2", "F2"),
        Keycode::F3 => ("F3", "F3"),
        Keycode::F4 => ("F4", "F4"),
        Keycode::F5 => ("F5", "F5"),
        Keycode::F6 => ("F6", "F6"),
        Keycode::F7 => ("F7", "F7"),
        Keycode::F8 => ("F8", "F8"),
        Keycode::F9 => ("F9", "F9"),
        Keycode::F10 => ("F10", "F10"),
        Keycode::F11 => ("F11", "F11"),
        Keycode::F12 => ("F12", "F12"),
        Keycode::Escape => ("Escape", "Escape"),
        Keycode::Space => ("Space", "Space"),
        Keycode::LControl => ("LControl", "LControl"),
        Keycode::RControl => ("RControl", "RControl"),
        Keycode::LShift => ("LShift", "LShift"),
        Keycode::RShift => ("RShift", "RShift"),
        Keycode::LAlt => ("LAlt", "LAlt"),
        Keycode::RAlt => ("RAlt", "RAlt"),
        Keycode::LMeta => ("Meta", "Meta"),
        Keycode::Enter => ("Enter", "Enter"),
        Keycode::Up => ("Up", "Up"),
        Keycode::Down => ("Down", "Down"),
        Keycode::Left => ("Left", "Left"),
        Keycode::Right => ("Right", "Right"),
        Keycode::Backspace => ("Backspace", "Backspace"),
        Keycode::CapsLock => ("CapsLock", "CapsLock"),
        Keycode::Tab => ("Tab", "Tab"),
        Keycode::Home => ("Home", "Home"),
        Keycode::End => ("End", "End"),
        Keycode::PageUp => ("PageUp", "PageUp"),
        Keycode::PageDown => ("PageDown", "PageDown"),
        Keycode::Insert => ("Insert", "Insert"),
        Keycode::Delete => ("Delete", "Delete"),
        Keycode::Numpad0 => ("0", "Numpad0"),
        Keycode::Numpad1 => ("1", "Numpad1"),
        Keycode::Numpad2 => ("2", "Numpad2"),
        Keycode::Numpad3 => ("3", "Numpad3"),
        Keycode::Numpad4 => ("4", "Numpad4"),
        Keycode::Numpad5 => ("5", "Numpad5"),
        Keycode::Numpad6 => ("6", "Numpad6"),
        Keycode::Numpad7 => ("7", "Numpad7"),
        Keycode::Numpad8 => ("8", "Numpad8"),
        Keycode::Numpad9 => ("9", "Numpad9"),
        Keycode::NumpadSubtract => ("-", "NumpadSubtract"),
        Keycode::NumpadAdd => ("+", "NumpadAdd"),
        Keycode::NumpadDivide => ("/", "NumpadDivide"),
        Keycode::NumpadMultiply => ("*", "NumpadMultiply"),
        Keycode::Grave => ("`", "Grave"),
        Keycode::Minus => ("-", "Minus"),
        Keycode::Equal => ("=", "Equal"),
        Keycode::LeftBracket => ("[", "LeftBracket"),
        Keycode::RightBracket => ("]", "RightBracket"),
        Keycode::BackSlash => ("\\", "BackSlash"),
        Keycode::Semicolon => (";", "Semicolon"),
        Keycode::Apostrophe => ("'", "Apostrophe"),
        Keycode::Comma => (",", "Comma"),
        Keycode::Dot => (".", "Dot"),
        Keycode::Slash => ("/", "Slash"),
        _ => {
            let s = format!("{key:?}");
            return (s.clone(), s);
        }
    };
    (display.to_string(), code.to_string())
}

fn push_key_changes(
    previous: &[device_query::Keycode],
    current: &[device_query::Keycode],
    time_ms: f64,
    presses: &mut Vec<KeyPressEvent>,
) {
    for key in current {
        if !previous.contains(key) {
            let (display, code) = keycode_to_string(key);
            presses.push(KeyPressEvent {
                key: display,
                key_code: code,
                time_ms,
                down: true,
            });
        }
    }

    for key in previous {
        if !current.contains(key) {
            let (display, code) = keycode_to_string(key);
            presses.push(KeyPressEvent {
                key: display,
                key_code: code,
                time_ms,
                down: false,
            });
        }
    }
}

/// Releases `code` if its latest event is a press. `flushed` is the key's
/// last event already drained to the incremental keyboard file, if any.
fn release_recorded_key(
    code: &str,
    time_ms: f64,
    presses: &mut Vec<KeyPressEvent>,
    flushed: Option<&KeyPressEvent>,
) {
    let release = presses
        .iter()
        .rev()
        .find(|event| event.key_code == code)
        .or(flushed)
        .filter(|event| event.down)
        .map(|event| KeyPressEvent {
            down: false,
            time_ms,
            ..event.clone()
        });
    if let Some(release) = release {
        presses.push(release);
    }
}

/// Time zero for cursor, click and key events: the start gate's arm point
/// when the pipeline was primed ahead of the recording, else the pipeline
/// epoch. `None` while a primed recording is still waiting for its cue.
fn input_epoch(start_gate: Option<&RecordingStartGate>, start_time: Timestamps) -> Option<Instant> {
    match start_gate {
        Some(gate) => gate
            .armed_instant()
            .map(|armed| armed.max(start_time.instant())),
        None => Some(start_time.instant()),
    }
}

#[tracing::instrument(name = "cursor", skip_all)]
#[allow(clippy::too_many_arguments)]
pub fn spawn_cursor_recorder(
    target: CursorCaptureTarget,
    cursors_dir: PathBuf,
    prev_cursors: Cursors,
    next_cursor_id: u32,
    start_time: Timestamps,
    start_gate: Option<RecordingStartGate>,
    incremental_outputs: IncrementalCaptureOutputs,
    keyboard_capture: bool,
) -> CursorActor {
    #[cfg(target_os = "linux")]
    if prefers_wayland_portal_cursor() {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(CursorActorResponse {
            cursors: prev_cursors,
            next_cursor_id,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        });
        return CursorActor {
            stop: None,
            stop_wakeup: None,
            thread: None,
            rx: rx.shared(),
        };
    }

    use device_query::{DeviceQuery, DeviceState};
    use std::time::Duration;
    use tracing::{error, info};

    let stop_token = CancellationToken::new();
    let (tx, rx) = oneshot::channel();
    let (stop_wakeup_tx, stop_wakeup_rx) = std::sync::mpsc::channel();

    let scope = crate::output_pipeline::PipelineBuildScope::current();
    if let Some(scope) = &scope {
        scope.register_token(stop_token.clone());
    }
    let completion = scope.map(|scope| scope.task_completion());
    let stop_token_child = stop_token.child_token();
    #[cfg(windows)]
    let stop_cut = crate::output_pipeline::StopCut::current();
    let thread = std::thread::spawn(move || {
        let _completion = completion;
        let crop_bounds = target.crop_bounds;
        let display = target.display;
        #[cfg(target_os = "linux")]
        let window_cursor = target.window.as_ref().and_then(|id| {
            X11WindowCursor::new(id)
                .inspect_err(|error| tracing::error!(%error, "X11 window cursor setup failed"))
                .ok()
        });
        #[cfg(target_os = "linux")]
        let mut last_window_position = None;
        #[cfg(any(windows, target_os = "macos"))]
        let mut last_window_crop: Option<CursorCropBounds> = None;
        #[cfg(target_os = "macos")]
        let window_frame_aspect = target
            .frame_size
            .filter(|(width, height)| *width > 0 && *height > 0)
            .map(|(width, height)| f64::from(width) / f64::from(height));
        // device_query's `DeviceState::new` asserts Accessibility trust on
        // macOS (and prompts for it). From macOS 27.3 Cap no longer needs that
        // grant: cursor position and mouse buttons read fine without it, and
        // held keys of other apps just read as released (issue #4410).
        #[cfg(target_os = "macos")]
        let device_state = DeviceState;
        #[cfg(not(target_os = "macos"))]
        let device_state = DeviceState::new();
        // Reading the held keys asks the OS about every key it knows (two
        // CoreGraphics queries per key on macOS, 256 GetAsyncKeyState calls
        // on Windows), so skip it when the keys are not being recorded.
        let held_keys = || {
            if keyboard_capture {
                device_state.get_keys()
            } else {
                Vec::new()
            }
        };
        #[cfg(target_os = "linux")]
        let mut privacy = keyboard_privacy::KeyboardPoll::default();
        #[cfg(target_os = "linux")]
        let mut held_keys = || {
            if keyboard_capture {
                privacy.sample(held_keys)
            } else {
                Some(Vec::new())
            }
        };
        #[cfg(not(target_os = "linux"))]
        let held_keys = || Some(held_keys());
        #[cfg(target_os = "linux")]
        let mut read_mouse = crate::screen_capture::xfwm::mouse_reader(&device_state);
        #[cfg(not(target_os = "linux"))]
        let read_mouse = || device_state.get_mouse();
        let mut last_mouse_state = read_mouse();
        let mut last_keys = held_keys().unwrap_or_default();

        let mut last_position =
            cap_cursor_capture::RawCursorPosition::from_coords(last_mouse_state.coords);

        std::fs::create_dir_all(&cursors_dir).unwrap();

        let mut response = CursorActorResponse {
            cursors: prev_cursors,
            next_cursor_id,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        };

        let has_incremental_outputs =
            incremental_outputs.cursor.is_some() || incremental_outputs.keyboard.is_some();
        let writer = CursorFileWriter::spawn(incremental_outputs.clone())
            .inspect_err(|e| error!("Failed to start cursor writer, writing inline: {e}"))
            .ok();
        let mut inline_files = IncrementalFiles::new(incremental_outputs.clone());
        let mut flushed = FlushedEvents::default();
        let mut last_flush = Instant::now();
        let flush_interval = Duration::from_secs(CURSOR_FLUSH_INTERVAL_SECS);
        let mut last_cursor_id: Option<String> = None;
        let mut last_cursor_image = None;
        let mut last_cursor_fingerprint: Option<CursorFingerprint> = None;
        let mut last_shape_check = Instant::now();
        let mut last_cursor_activity = Instant::now();
        let mut boundary = target.limit_to_target.then(CursorBoundary::default);
        let mut awaiting_start = start_gate.is_some() || target.limit_to_target;

        loop {
            if stop_token_child.is_cancelled() {
                break;
            }

            if stop_wakeup_rx
                .recv_timeout(Duration::from_millis(16))
                .is_ok()
            {
                break;
            }

            // Input after the stop request is not recorded, however late the
            // stop reaches the recorder. This poll's events are stamped with
            // the instant checked here, so none lands past the cut.
            #[cfg(windows)]
            let tick = Instant::now();
            #[cfg(windows)]
            if stop_cut
                .as_ref()
                .is_some_and(|cut| cut.excludes(tick, STOP_CUT_INPUT_TOLERANCE))
            {
                break;
            }

            let Some(epoch) = input_epoch(start_gate.as_ref(), start_time) else {
                last_mouse_state = read_mouse();
                last_position =
                    cap_cursor_capture::RawCursorPosition::from_coords(last_mouse_state.coords);
                last_keys = held_keys().unwrap_or_default();
                continue;
            };
            #[cfg(windows)]
            let elapsed = tick.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
            #[cfg(not(windows))]
            let elapsed = epoch.elapsed().as_secs_f64() * 1000.0;
            let mouse_state = read_mouse();

            let position = cap_cursor_capture::RawCursorPosition::from_coords(mouse_state.coords);
            // The first sample after the gate opens is always recorded so the
            // cursor has a known position at the recording's time zero.
            let position_changed = position != last_position || std::mem::take(&mut awaiting_start);

            if position_changed {
                last_position = position;
            }
            #[cfg(target_os = "linux")]
            let window_position = window_cursor.as_ref().and_then(X11WindowCursor::position);
            #[cfg(target_os = "linux")]
            let position_changed = position_changed
                || (target.window.is_some() && window_position != last_window_position);
            #[cfg(target_os = "linux")]
            {
                last_window_position = window_position;
            }
            // A window recording follows the window, so the cursor has to be
            // placed against where the window is now, not where it started.
            #[cfg(windows)]
            let window_crop = target
                .window
                .as_ref()
                .and_then(|window| windows_window_crop(window, &display));
            #[cfg(target_os = "macos")]
            let window_crop = target
                .window
                .as_ref()
                .and_then(|window| macos_window_crop(window, &display, window_frame_aspect));
            #[cfg(any(windows, target_os = "macos"))]
            let position_changed =
                position_changed || (window_crop.is_some() && window_crop != last_window_crop);
            #[cfg(any(windows, target_os = "macos"))]
            {
                if window_crop.is_some() {
                    last_window_crop = window_crop;
                }
            }
            #[cfg(any(windows, target_os = "macos"))]
            let crop_bounds = last_window_crop.unwrap_or(crop_bounds);

            let position_changed = position_changed || boundary.as_ref().is_some_and(|b| b.outside);
            let normalized_position = std::cell::LazyCell::new(|| {
                #[cfg(target_os = "linux")]
                if target.window.is_some() {
                    return window_position;
                }
                position
                    .relative_to_display(display)
                    .and_then(|p| p.normalize())
                    .map(|p| p.with_crop(crop_bounds))
                    .map(|p| (p.x(), p.y()))
            });
            if boundary.as_mut().is_none_or(|boundary| {
                boundary.includes(
                    *normalized_position,
                    elapsed,
                    &mut response,
                    flushed.last_move.as_ref(),
                )
            }) {
                // Reading the cursor image builds a full TIFF of every
                // representation (~0.5 ms, ~580 KB on a Retina Mac), so a still
                // pointer only compares the cheap fingerprint, and only every
                // STATIONARY_SHAPE_CHECK_INTERVAL. The TIFF is built only for a
                // shape that has not been registered yet.
                let buttons_changed = buttons_changed(
                    &last_mouse_state.button_pressed,
                    &mouse_state.button_pressed,
                );
                let previous_cursor_id = last_cursor_id.clone();
                let sample_image = should_sample_cursor_image(
                    position_changed,
                    buttons_changed,
                    previous_cursor_id.is_some(),
                    last_shape_check.elapsed()
                        >= stationary_shape_check_interval(last_cursor_activity.elapsed()),
                );
                if position_changed || buttons_changed {
                    last_cursor_activity = Instant::now();
                }
                if sample_image {
                    last_shape_check = Instant::now();
                }
                let cursor_id = if !sample_image {
                    last_cursor_id.clone()
                } else {
                    // While the pointer moves the shape rarely changes, so compare
                    // the raw bitmap first and build the TIFF only for a new shape.
                    let known = last_cursor_id
                        .is_some()
                        .then_some(last_cursor_fingerprint.as_ref())
                        .flatten();
                    match sample_cursor(known) {
                        CursorSample::Unchanged => last_cursor_id.clone(),
                        CursorSample::Read {
                            fingerprint,
                            data: Some(data),
                        } => {
                            let cursor_id = cursor_id_for_image(
                                data,
                                &mut response,
                                &cursors_dir,
                                writer.as_ref(),
                                &mut last_cursor_image,
                            );
                            last_cursor_id = Some(cursor_id.clone());
                            // Only a registered image may short-circuit later ticks;
                            // a failed decode or save keeps retrying.
                            last_cursor_fingerprint = last_cursor_image.as_ref().and(fingerprint);
                            Some(cursor_id)
                        }
                        CursorSample::Read { data: None, .. } => last_cursor_id.clone(),
                    }
                };

                if let Some(cursor_id) = cursor_id {
                    if previous_cursor_id
                        .as_deref()
                        .is_some_and(|previous| previous != cursor_id)
                    {
                        last_cursor_activity = Instant::now();
                    }

                    // Playback takes the drawn shape from move events only, so a shape
                    // change under a still pointer is written as a move to the same
                    // position.
                    if records_cursor_move(
                        position_changed,
                        previous_cursor_id.as_deref(),
                        &cursor_id,
                    ) && let Some((x, y)) = *normalized_position
                    {
                        let mouse_event = CursorMoveEvent {
                            active_modifiers: vec![],
                            cursor_id: cursor_id.clone(),
                            time_ms: elapsed,
                            x,
                            y,
                        };
                        response.push_move_deduped(mouse_event, flushed.last_move.as_ref());
                    }

                    for (num, &pressed) in mouse_state.button_pressed.iter().enumerate() {
                        let Some(prev) = last_mouse_state.button_pressed.get(num) else {
                            continue;
                        };

                        if pressed == *prev
                            || boundary.as_mut().is_some_and(|boundary| {
                                !boundary.accept_button_change(num as u8, pressed)
                            })
                        {
                            continue;
                        }

                        let mouse_event = CursorClickEvent {
                            down: pressed,
                            active_modifiers: vec![],
                            cursor_num: num as u8,
                            cursor_id: cursor_id.clone(),
                            time_ms: elapsed,
                        };
                        response.clicks.push(mouse_event);
                    }

                    // Mouse state only advances once a shape is known, so a button
                    // change made before the first shape is still written with it.
                    last_mouse_state = mouse_state;
                }
            } else {
                last_mouse_state = mouse_state;
            }

            if let Some(current_keys) = held_keys() {
                push_key_changes(
                    &last_keys,
                    &current_keys,
                    elapsed,
                    &mut response.keyboard_presses,
                );
                last_keys = current_keys;
            } else {
                for key in last_keys.drain(..) {
                    let (_, code) = keycode_to_string(&key);
                    release_recorded_key(
                        &code,
                        elapsed,
                        &mut response.keyboard_presses,
                        flushed.last_key_presses.get(&code),
                    );
                }
            }

            let cursor_buffer_full = incremental_outputs.cursor.is_some()
                && response.moves.len() >= MAX_IN_MEMORY_CURSOR_MOVES;
            if has_incremental_outputs
                && (last_flush.elapsed() >= flush_interval || cursor_buffer_full)
            {
                let delta = flushed.take(&incremental_outputs, &mut response);
                match &writer {
                    Some(writer) => writer.flush(delta),
                    None => inline_files.flush(delta),
                }
                last_flush = Instant::now();
            }
        }

        info!("cursor recorder done");

        let stopped_at = Instant::now();
        #[cfg(windows)]
        let stopped_at = input_stop_instant(stop_cut.as_ref(), stopped_at);
        if let Some(epoch) = input_epoch(start_gate.as_ref(), start_time)
            && let Some((previous, last)) = flushed.trailing_move_pair(&response.moves)
            && let Some(confirmation) = still_shape_confirmation_pair(
                previous,
                last,
                stopped_at.saturating_duration_since(epoch).as_secs_f64() * 1000.0,
            )
        {
            response.moves.push(confirmation);
        }

        let delta =
            has_incremental_outputs.then(|| flushed.take(&incremental_outputs, &mut response));
        let unpersisted = match writer {
            Some(writer) => {
                let unpersisted = writer.unpersisted.clone();
                let unsaved = writer.finish(delta);
                response.cursors.retain(|_, cursor| {
                    !unsaved.iter().any(|path| path.ends_with(&cursor.file_name))
                });
                unpersisted
                    .lock()
                    .map(|mut guard| std::mem::take(&mut *guard))
                    .unwrap_or_default()
            }
            None => {
                if let Some(delta) = delta {
                    inline_files.flush(delta);
                }
                inline_files.take_unpersisted()
            }
        };
        response.moves.extend(unpersisted.moves);
        response.clicks.extend(unpersisted.clicks);
        response
            .keyboard_presses
            .extend(unpersisted.keyboard_presses);

        let _ = tx.send(response);
    });

    CursorActor {
        stop: Some(stop_token.drop_guard()),
        stop_wakeup: Some(stop_wakeup_tx),
        thread: Some(thread),
        rx: rx.shared(),
    }
}

fn stationary_shape_check_interval(since_activity: std::time::Duration) -> std::time::Duration {
    if since_activity < STATIONARY_SHAPE_SETTLE {
        STATIONARY_SHAPE_CHECK_INTERVAL
    } else {
        SETTLED_SHAPE_CHECK_INTERVAL
    }
}

/// Whether this tick reads the cursor image: always when it records a move or
/// a click, or before any shape is known, and otherwise at the stationary
/// check interval.
fn should_sample_cursor_image(
    position_changed: bool,
    buttons_changed: bool,
    has_cursor_id: bool,
    stationary_check_due: bool,
) -> bool {
    position_changed || buttons_changed || !has_cursor_id || stationary_check_due
}

/// Whether this tick writes a move event: when the pointer moved, or when it
/// stayed put and its shape changed from the last known one.
fn records_cursor_move(
    position_changed: bool,
    previous_cursor_id: Option<&str>,
    cursor_id: &str,
) -> bool {
    position_changed || previous_cursor_id.is_some_and(|previous| previous != cursor_id)
}

/// A closing move at the stop time when the recording ends on a shape change
/// under a still pointer. The stationary check kept seeing that shape until
/// the stop, but on its own the event is zero milliseconds long, and loading
/// replaces short-lived final shapes with the pointer.
#[cfg(test)]
fn still_shape_confirmation(moves: &[CursorMoveEvent], stop_ms: f64) -> Option<CursorMoveEvent> {
    let [.., previous, last] = moves else {
        return None;
    };
    still_shape_confirmation_pair(previous, last, stop_ms)
}

fn still_shape_confirmation_pair(
    previous: &CursorMoveEvent,
    last: &CursorMoveEvent,
    stop_ms: f64,
) -> Option<CursorMoveEvent> {
    let dx = last.x - previous.x;
    let dy = last.y - previous.y;
    let shape_only =
        (dx * dx + dy * dy) < MIN_CURSOR_MOVE_DELTA_SQ && previous.cursor_id != last.cursor_id;
    (shape_only && stop_ms > last.time_ms).then(|| CursorMoveEvent {
        time_ms: stop_ms,
        ..last.clone()
    })
}

/// Whether any button present in both samples changed state: the same pairs
/// the click events below are generated from.
fn buttons_changed(previous: &[bool], current: &[bool]) -> bool {
    previous
        .iter()
        .zip(current)
        .any(|(previous, current)| previous != current)
}

fn cursor_id_for_image(
    data: CursorData,
    response: &mut CursorActorResponse,
    cursors_dir: &Path,
    writer: Option<&CursorFileWriter>,
    last_cursor_image: &mut Option<(Vec<u8>, [u64; 2], String)>,
) -> String {
    use sha2::{Digest, Sha256};

    // Hashing a large macOS cursor TIFF costs milliseconds, and the image
    // rarely changes between ticks.
    let hotspot = [data.hotspot.x.to_bits(), data.hotspot.y.to_bits()];
    if let Some((image, cached_hotspot, cursor_id)) = last_cursor_image
        && *image == data.image
        && *cached_hotspot == hotspot
    {
        return cursor_id.clone();
    }

    let hash_bytes = Sha256::digest(&data.image);
    let cursor_hash = Sha256::new()
        .chain_update(hash_bytes)
        .chain_update(hotspot[0].to_le_bytes())
        .chain_update(hotspot[1].to_le_bytes())
        .finalize();
    let id = u64::from_le_bytes(
        cursor_hash[..8]
            .try_into()
            .expect("sha256 produces at least 8 bytes"),
    );

    let cursor_id = if let Some(existing_id) = response.cursors.get(&id) {
        existing_id.id.to_string()
    } else {
        let cursor_id = response.next_cursor_id.to_string();
        let file_name = format!("cursor_{cursor_id}.png");
        let cursor_path = cursors_dir.join(&file_name);

        if let Ok(image) = image::load_from_memory(&data.image) {
            let rgba_image = image.into_rgba8();

            let saved = match writer {
                Some(writer) => writer.save_image(cursor_path, rgba_image),
                None => save_cursor_image(&cursor_path, &rgba_image),
            };
            if saved {
                #[cfg(target_os = "macos")]
                let shape = cap_cursor_info::CursorShapeMacOS::from_hash(&hex::encode(hash_bytes))
                    .map(Into::into);
                #[cfg(not(target_os = "macos"))]
                let shape = data.shape;
                response.cursors.insert(
                    id,
                    Cursor {
                        file_name,
                        id: response.next_cursor_id,
                        hotspot: data.hotspot,
                        shape,
                    },
                );
                response.next_cursor_id += 1;
            }
        }

        cursor_id
    };

    *last_cursor_image = response
        .cursors
        .contains_key(&id)
        .then(|| (data.image, hotspot, cursor_id.clone()));
    cursor_id
}

#[derive(Debug, Clone)]
struct CursorData {
    image: Vec<u8>,
    hotspot: XY<f64>,
    #[cfg(not(target_os = "macos"))]
    shape: Option<CursorShape>,
}

/// Cheap enough to take every tick (~0.1 ms against ~0.4 ms for the TIFF),
/// and changes whenever the TIFF would, since both come from the same image.
#[cfg(target_os = "macos")]
#[derive(PartialEq)]
struct CursorFingerprint {
    pixels: Vec<u8>,
    bitmap: (usize, usize, usize),
    size: (u64, u64),
    hotspot: (u64, u64),
}

#[cfg(not(target_os = "macos"))]
#[derive(PartialEq)]
struct CursorFingerprint;

enum CursorSample {
    /// The cursor still matches the fingerprint of the last registered image.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Unchanged,
    Read {
        fingerprint: Option<CursorFingerprint>,
        data: Option<CursorData>,
    },
}

#[cfg(not(target_os = "macos"))]
fn sample_cursor(_known: Option<&CursorFingerprint>) -> CursorSample {
    CursorSample::Read {
        fingerprint: None,
        data: get_cursor_data(),
    }
}

/// One read of the current cursor per tick: its fingerprint, and its encoded
/// image only when that fingerprint differs from `known`, both from the same
/// `NSCursor` so a shape change between two reads can't pair them wrongly.
#[cfg(target_os = "macos")]
fn sample_cursor(known: Option<&CursorFingerprint>) -> CursorSample {
    use objc::rc::autoreleasepool;
    use objc2::{ClassType, msg_send, rc::Retained};
    use objc2_app_kit::NSCursor;

    autoreleasepool(|| unsafe {
        #[allow(deprecated)]
        let Some(cursor) = NSCursor::currentSystemCursor().or_else(|| {
            let cursor: Option<Retained<NSCursor>> = msg_send![NSCursor::class(), currentCursor];
            cursor
        }) else {
            return CursorSample::Read {
                fingerprint: None,
                data: None,
            };
        };
        let fingerprint = macos_cursor_fingerprint(&cursor);
        if fingerprint.is_some() && fingerprint.as_ref() == known {
            return CursorSample::Unchanged;
        }
        CursorSample::Read {
            data: macos_cursor_data(&cursor),
            fingerprint,
        }
    })
}

#[cfg(target_os = "macos")]
fn macos_cursor_fingerprint(cursor: &objc2_app_kit::NSCursor) -> Option<CursorFingerprint> {
    use core_graphics::image::CGImageRef;
    use foreign_types_shared::ForeignTypeRef;
    use objc::{sel, sel_impl};
    use objc2::{msg_send, rc::Retained};
    use objc2_app_kit::NSImage;

    unsafe {
        let image: Option<Retained<NSImage>> = msg_send![cursor, image];
        let image = image?;
        let size = image.size();
        let hotspot = cursor.hotSpot();
        let image_ptr = Retained::as_ptr(&image) as *mut objc::runtime::Object;
        let nil = std::ptr::null_mut::<objc::runtime::Object>();
        // `CGImageForProposedRect:context:hints:` returns an autoreleased
        // CGImageRef, valid for the caller's autorelease pool.
        let cg_image: *mut std::ffi::c_void = objc::msg_send![
            image_ptr,
            CGImageForProposedRect: std::ptr::null_mut::<std::ffi::c_void>()
            context: nil
            hints: nil
        ];
        if cg_image.is_null() {
            return None;
        }
        let cg_image = CGImageRef::from_ptr(cg_image.cast());
        Some(CursorFingerprint {
            pixels: cg_image.data().bytes().to_vec(),
            bitmap: (
                cg_image.width(),
                cg_image.height(),
                cg_image.bytes_per_row(),
            ),
            size: (size.width.to_bits(), size.height.to_bits()),
            hotspot: (hotspot.x.to_bits(), hotspot.y.to_bits()),
        })
    }
}

#[cfg(target_os = "macos")]
fn macos_cursor_data(cursor: &objc2_app_kit::NSCursor) -> Option<CursorData> {
    use objc2::{msg_send, rc::Retained};
    use objc2_app_kit::NSImage;

    unsafe {
        // AppKit can return nil for transient system cursors despite NSCursor.image's nonnull annotation.
        let image: Option<Retained<NSImage>> = msg_send![cursor, image];
        let image = image?;
        let size = image.size();
        let hotspot = cursor.hotSpot();
        if !size.width.is_finite()
            || !size.height.is_finite()
            || size.width <= 0.0
            || size.height <= 0.0
            || !hotspot.x.is_finite()
            || !hotspot.y.is_finite()
        {
            return None;
        }

        let image_data = image.TIFFRepresentation()?;
        let image = image_data.as_bytes_unchecked().to_vec();

        Some(CursorData {
            image,
            hotspot: XY::new(hotspot.x / size.width, hotspot.y / size.height),
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_cursor_tests {
    use super::{macos_cursor_data, macos_cursor_fingerprint};
    use objc2::{AllocAnyThread, class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{NSCursor, NSImage};

    #[test]
    fn cursor_without_image_is_skipped() {
        let cursor = unsafe { NSCursor::new() };
        assert!(macos_cursor_data(&cursor).is_none());
    }

    #[test]
    fn zero_sized_cursor_is_skipped() {
        let image = unsafe { NSImage::initWithSize(NSImage::alloc(), Default::default()) };
        let cursor = NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, Default::default());
        assert!(macos_cursor_data(&cursor).is_none());
    }

    fn cursor_with(color: [u8; 4]) -> Retained<NSCursor> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba(color))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let data: Retained<AnyObject> = unsafe {
            msg_send![class!(NSData), dataWithBytes: png.as_ptr().cast::<std::ffi::c_void>(), length: png.len()]
        };
        let image: Retained<NSImage> = unsafe { msg_send![NSImage::alloc(), initWithData: &*data] };
        NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, Default::default())
    }

    #[test]
    fn the_fingerprint_tells_cursor_shapes_apart_without_encoding_them() {
        let arrow = macos_cursor_fingerprint(&cursor_with([20, 40, 80, 255])).unwrap();
        let same = macos_cursor_fingerprint(&cursor_with([20, 40, 80, 255])).unwrap();
        let recolored = macos_cursor_fingerprint(&cursor_with([200, 40, 80, 255])).unwrap();
        assert!(arrow == same);
        assert!(arrow != recolored);
        assert!(!arrow.pixels.is_empty());
    }

    #[test]
    fn a_cursor_without_an_image_has_no_fingerprint() {
        let cursor = unsafe { NSCursor::new() };
        assert!(macos_cursor_fingerprint(&cursor).is_none());
    }

    #[test]
    fn valid_cursor_keeps_image_and_hotspot() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 80, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let data: Retained<AnyObject> = unsafe {
            msg_send![class!(NSData), dataWithBytes: png.as_ptr().cast::<std::ffi::c_void>(), length: png.len()]
        };
        let image: Retained<NSImage> = unsafe { msg_send![NSImage::alloc(), initWithData: &*data] };
        let cursor = NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, Default::default());
        let image = unsafe { cursor.image() };
        let expected_image = unsafe {
            image
                .TIFFRepresentation()
                .unwrap()
                .as_bytes_unchecked()
                .to_vec()
        };
        let size = unsafe { image.size() };
        let hotspot = unsafe { cursor.hotSpot() };
        let actual = macos_cursor_data(&cursor).unwrap();

        assert_eq!(actual.image, expected_image);
        assert_eq!(actual.hotspot.x, hotspot.x / size.width);
        assert_eq!(actual.hotspot.y, hotspot.y / size.height);
    }
}

#[cfg(target_os = "linux")]
fn get_cursor_data() -> Option<CursorData> {
    thread_local! {
        static X11_CURSOR: std::cell::RefCell<X11CursorSource> = std::cell::RefCell::default();
    }

    X11_CURSOR
        .with_borrow_mut(X11CursorSource::cursor_data)
        .or_else(fallback_cursor_data)
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct X11CursorSource {
    connection: Option<x11rb::rust_connection::RustConnection>,
    last_image: Option<X11CursorImage>,
}

#[cfg(target_os = "linux")]
struct X11CursorImage {
    width: u16,
    height: u16,
    pixels: Vec<u32>,
    png: Vec<u8>,
}

#[cfg(target_os = "linux")]
impl X11CursorSource {
    fn cursor_data(&mut self) -> Option<CursorData> {
        let cursor = self.cursor_image()?;

        let width = u32::from(cursor.width);
        let height = u32::from(cursor.height);
        if width == 0 || height == 0 {
            return None;
        }

        Some(CursorData {
            image: self.png(cursor.width, cursor.height, cursor.cursor_image)?,
            hotspot: XY::new(
                f64::from(cursor.xhot) / f64::from(width),
                f64::from(cursor.yhot) / f64::from(height),
            ),
            shape: None,
        })
    }

    fn cursor_image(&mut self) -> Option<x11rb::protocol::xfixes::GetCursorImageReply> {
        use x11rb::protocol::xfixes::ConnectionExt as _;

        if let Some(connection) = self.connection.take()
            && let Some(cursor) = connection
                .xfixes_get_cursor_image()
                .ok()
                .and_then(|cookie| cookie.reply().ok())
        {
            self.connection = Some(connection);
            return Some(cursor);
        }

        let (connection, _) = x11rb::connect(None).ok()?;
        connection.xfixes_query_version(5, 0).ok()?.reply().ok()?;
        let cursor = connection.xfixes_get_cursor_image().ok()?.reply().ok()?;
        self.connection = Some(connection);
        Some(cursor)
    }

    fn png(&mut self, width: u16, height: u16, pixels: Vec<u32>) -> Option<Vec<u8>> {
        if let Some(last) = &self.last_image
            && last.width == width
            && last.height == height
            && last.pixels == pixels
        {
            return Some(last.png.clone());
        }

        let png = x11_cursor_png(width, height, &pixels)?;
        self.last_image = Some(X11CursorImage {
            width,
            height,
            pixels,
            png: png.clone(),
        });
        Some(png)
    }
}

#[cfg(target_os = "linux")]
fn x11_cursor_png(width: u16, height: u16, pixels: &[u32]) -> Option<Vec<u8>> {
    let pixel_count = usize::from(width).checked_mul(usize::from(height))?;
    if pixels.len() != pixel_count {
        return None;
    }

    let mut rgba = Vec::with_capacity(pixel_count.checked_mul(4)?);
    for &pixel in pixels {
        rgba.push(((pixel >> 16) & 0xff) as u8);
        rgba.push(((pixel >> 8) & 0xff) as u8);
        rgba.push((pixel & 0xff) as u8);
        rgba.push(((pixel >> 24) & 0xff) as u8);
    }

    let image = image::RgbaImage::from_raw(u32::from(width), u32::from(height), rgba)?;
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .ok()?;
    Some(bytes.into_inner())
}

#[cfg(target_os = "linux")]
fn fallback_cursor_data() -> Option<CursorData> {
    use std::sync::OnceLock;

    static CURSOR_PNG: OnceLock<Vec<u8>> = OnceLock::new();

    let image = CURSOR_PNG.get_or_init(linux_cursor_png).clone();
    if image.is_empty() {
        return None;
    }

    Some(CursorData {
        image,
        hotspot: XY::new(0.0, 0.0),
        shape: None,
    })
}

#[cfg(target_os = "linux")]
fn linux_cursor_png() -> Vec<u8> {
    let mut image = image::RgbaImage::new(24, 24);
    for y in 0..18 {
        for x in 0..=y.min(10) {
            image.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    for y in 2..15 {
        for x in 1..=y.min(8) {
            image.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }

    let mut bytes = std::io::Cursor::new(Vec::new());
    if image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .is_err()
    {
        return Vec::new();
    }
    bytes.into_inner()
}

#[cfg(all(test, target_os = "linux"))]
mod x11_cursor_tests {
    use super::{X11CursorSource, x11_cursor_png};

    #[test]
    fn cached_cursor_pngs_match_a_fresh_encode() {
        let mut source = X11CursorSource::default();
        let arrow = vec![0xff00_0000; 6];
        let hand = vec![0x80ff_ffff; 6];

        for (width, height, pixels) in [
            (2, 3, &arrow),
            (2, 3, &arrow),
            (2, 3, &hand),
            (3, 2, &hand),
            (2, 3, &arrow),
        ] {
            assert_eq!(
                source.png(width, height, pixels.clone()),
                x11_cursor_png(width, height, pixels)
            );
        }
    }

    #[test]
    fn cursor_pixels_are_encoded_as_rgba() {
        let png = x11_cursor_png(1, 1, &[0x8011_2233]).unwrap();
        let image = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [0x11, 0x22, 0x33, 0x80]);
    }

    #[test]
    fn cursor_with_mismatched_pixel_count_is_skipped() {
        let mut source = X11CursorSource::default();
        assert_eq!(source.png(2, 2, vec![0; 3]), None);
    }
}

#[cfg(windows)]
fn get_cursor_data() -> Option<CursorData> {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::{
        BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, GetObjectA, ReleaseDC, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{CURSORINFO, CURSORINFO_FLAGS, GetCursorInfo};
    use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, GetIconInfo, ICONINFO};

    unsafe {
        // Get cursor info
        let mut cursor_info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            flags: CURSORINFO_FLAGS(0),
            hCursor: Default::default(),
            ptScreenPos: POINT::default(),
        };

        if GetCursorInfo(&mut cursor_info).is_err() {
            return None;
        }

        if cursor_info.hCursor.is_invalid() {
            return None;
        }

        // Rendering, trimming and PNG-encoding the cursor every tick only to hash it is wasted
        // while the shape is unchanged. Keyed on the handle, so a cursor scheme change that keeps
        // the system cursor handles shows the old image until the shape changes; key on the
        // bitmap contents instead if that ever matters.
        thread_local! {
            static LAST_CURSOR: std::cell::RefCell<Option<(usize, CursorData)>> =
                const { std::cell::RefCell::new(None) };
        }
        let handle = cursor_info.hCursor.0 as usize;
        if let Some(cached) = LAST_CURSOR.with_borrow(|last| {
            last.as_ref()
                .filter(|(last_handle, _)| *last_handle == handle)
                .map(|(_, data)| data.clone())
        }) {
            return Some(cached);
        }

        // Get icon info
        let mut icon_info = ICONINFO::default();
        if GetIconInfo(cursor_info.hCursor.into(), &mut icon_info).is_err() {
            return None;
        }

        // Get bitmap info for the cursor
        let mut bitmap = BITMAP::default();
        let bitmap_handle = if !icon_info.hbmColor.is_invalid() {
            icon_info.hbmColor
        } else {
            icon_info.hbmMask
        };

        if GetObjectA(
            bitmap_handle.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut _ as *mut _),
        ) == 0
        {
            // Clean up handles
            if !icon_info.hbmColor.is_invalid() {
                let _ = DeleteObject(icon_info.hbmColor.into());
            }
            if !icon_info.hbmMask.is_invalid() {
                let _ = DeleteObject(icon_info.hbmMask.into());
            }
            return None;
        }

        // Create DCs
        let screen_dc = GetDC(Some(HWND::default()));
        let mem_dc = CreateCompatibleDC(Some(screen_dc));

        // Get cursor dimensions
        let width = bitmap.bmWidth;
        let height = if icon_info.hbmColor.is_invalid() && bitmap.bmHeight > 0 {
            // For mask cursors, the height is doubled (AND mask + XOR mask)
            bitmap.bmHeight / 2
        } else {
            bitmap.bmHeight
        };

        // Create bitmap info header for 32-bit RGBA
        let bi = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // Negative for top-down DIB
            biPlanes: 1,
            biBitCount: 32, // 32-bit RGBA
            biCompression: 0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let bitmap_info = BITMAPINFO {
            bmiHeader: bi,
            bmiColors: [Default::default()],
        };

        // Create DIB section
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            Some(mem_dc),
            &bitmap_info,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        );

        if dib.is_err() {
            // Clean up
            let _ = DeleteDC(mem_dc);
            ReleaseDC(Some(HWND::default()), screen_dc);
            if !icon_info.hbmColor.is_invalid() {
                let _ = DeleteObject(icon_info.hbmColor.into());
            }
            if !icon_info.hbmMask.is_invalid() {
                let _ = DeleteObject(icon_info.hbmMask.into());
            }
            return None;
        }

        let dib = dib.unwrap();

        // Select DIB into DC
        let old_bitmap = SelectObject(mem_dc, dib.into());

        // Draw the cursor onto our bitmap with transparency
        if DrawIconEx(
            mem_dc,
            0,
            0,
            cursor_info.hCursor.into(),
            0, // Use actual size
            0, // Use actual size
            0,
            None,
            DI_NORMAL,
        )
        .is_err()
        {
            // Clean up
            SelectObject(mem_dc, old_bitmap);
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(Some(HWND::default()), screen_dc);
            if !icon_info.hbmColor.is_invalid() {
                let _ = DeleteObject(icon_info.hbmColor.into());
            }
            if !icon_info.hbmMask.is_invalid() {
                let _ = DeleteObject(icon_info.hbmMask.into());
            }
            return None;
        }

        // Get image data
        let size = (width * height * 4) as usize;
        let mut image_data = vec![0u8; size];
        std::ptr::copy_nonoverlapping(bits, image_data.as_mut_ptr() as *mut _, size);

        // Calculate hotspot
        let mut hotspot_x = if !icon_info.fIcon.as_bool() {
            icon_info.xHotspot as f64 / width as f64
        } else {
            0.5
        };

        let mut hotspot_y = if !icon_info.fIcon.as_bool() {
            icon_info.yHotspot as f64 / height as f64
        } else {
            0.5
        };

        // Cleanup
        SelectObject(mem_dc, old_bitmap);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(Some(HWND::default()), screen_dc);
        if !icon_info.hbmColor.is_invalid() {
            let _ = DeleteObject(icon_info.hbmColor.into());
        }
        if !icon_info.hbmMask.is_invalid() {
            let _ = DeleteObject(icon_info.hbmMask.into());
        }

        // Process the image data to ensure proper alpha channel
        for i in (0..size).step_by(4) {
            // Windows DIB format is BGRA, we need to:
            // 1. Swap B and R channels
            image_data.swap(i, i + 2); // R <- B

            // 2. Pre-multiply alpha if needed
            // This is already handled by DrawIconEx
        }

        // Convert to RGBA image
        let mut rgba_image = image::RgbaImage::from_raw(width as u32, height as u32, image_data)?;

        // For text cursor (I-beam), enhance visibility by adding a shadow/outline
        // Check if this is likely a text cursor by examining dimensions and pixels
        let is_text_cursor = width <= 20 && height >= 20 && width <= height / 2;

        if is_text_cursor {
            // Add a subtle shadow/outline to make it visible on white backgrounds
            for y in 0..height as u32 {
                for x in 0..width as u32 {
                    let pixel = rgba_image.get_pixel(x, y);
                    // If this is a solid pixel of the cursor
                    if pixel[3] > 200 {
                        // If alpha is high (visible pixel)
                        // Add shadow pixels around it
                        for dx in [-1, 0, 1].iter() {
                            for dy in [-1, 0, 1].iter() {
                                let nx = x as i32 + dx;
                                let ny = y as i32 + dy;

                                // Skip if out of bounds or same pixel
                                if nx < 0
                                    || ny < 0
                                    || nx >= width
                                    || ny >= height
                                    || (*dx == 0 && *dy == 0)
                                {
                                    continue;
                                }

                                let nx = nx as u32;
                                let ny = ny as u32;

                                let shadow_pixel = rgba_image.get_pixel(nx, ny);
                                // Only add shadow where there isn't already content
                                if shadow_pixel[3] < 100 {
                                    rgba_image.put_pixel(nx, ny, image::Rgba([0, 0, 0, 100]));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Find the bounds of non-transparent pixels to trim whitespace
        let mut min_x = width as u32;
        let mut min_y = height as u32;
        let mut max_x = 0u32;
        let mut max_y = 0u32;

        let mut has_content = false;

        for y in 0..height as u32 {
            for x in 0..width as u32 {
                let pixel = rgba_image.get_pixel(x, y);
                if pixel[3] > 0 {
                    // If pixel has any opacity
                    has_content = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }

        // Only trim if we found content and there's actually whitespace to trim
        let trimmed_image = if has_content
            && (min_x > 0 || min_y > 0 || max_x < width as u32 - 1 || max_y < height as u32 - 1)
        {
            // Add a small padding (2 pixels) around the content
            let padding = 2u32;
            let trim_min_x = min_x.saturating_sub(padding);
            let trim_min_y = min_y.saturating_sub(padding);
            let trim_max_x = (max_x + padding).min(width as u32 - 1);
            let trim_max_y = (max_y + padding).min(height as u32 - 1);

            let trim_width = trim_max_x - trim_min_x + 1;
            let trim_height = trim_max_y - trim_min_y + 1;

            // Create a new image with the trimmed dimensions
            let mut trimmed = image::RgbaImage::new(trim_width, trim_height);

            // Copy the content to the new image
            for y in 0..trim_height {
                for x in 0..trim_width {
                    let src_x = trim_min_x + x;
                    let src_y = trim_min_y + y;
                    let pixel = rgba_image.get_pixel(src_x, src_y);
                    trimmed.put_pixel(x, y, *pixel);
                }
            }

            // Adjust hotspot coordinates for the trimmed image
            hotspot_x = (hotspot_x * width as f64 - trim_min_x as f64) / trim_width as f64;
            hotspot_y = (hotspot_y * height as f64 - trim_min_y as f64) / trim_height as f64;

            trimmed
        } else {
            rgba_image
        };

        // Convert to PNG format
        let mut png_data = Vec::new();
        trimmed_image
            .write_to(
                &mut std::io::Cursor::new(&mut png_data),
                image::ImageFormat::Png,
            )
            .ok()?;

        let data = CursorData {
            image: png_data,
            hotspot: XY::new(hotspot_x, hotspot_y),
            shape: CursorShape::try_from(&cursor_info.hCursor).ok(),
        };
        LAST_CURSOR.set(Some((handle, data.clone())));
        Some(data)
    }
}

#[cfg(test)]
mod stationary_shape_tests {
    use super::{
        CursorActorResponse, Cursors, FlushedEvents, IncrementalCaptureOutputs,
        records_cursor_move, should_sample_cursor_image, still_shape_confirmation,
        still_shape_confirmation_pair,
    };
    use cap_project::{
        CursorEvents, CursorMoveEvent, MIN_VISIBLE_CURSOR_SHAPE_MS, SHORT_CURSOR_SHAPE_DEBOUNCE_MS,
    };
    use std::path::PathBuf;

    fn cursor_move(time_ms: f64, x: f64, cursor_id: &str) -> CursorMoveEvent {
        CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: cursor_id.into(),
            time_ms,
            x,
            y: 0.5,
        }
    }

    #[test]
    fn a_final_still_shape_change_lasts_until_the_stop() {
        let mut moves = vec![
            cursor_move(0.0, 0.2, "arrow"),
            cursor_move(500.0, 0.4, "arrow"),
            cursor_move(3000.0, 0.4, "ibeam"),
        ];
        let confirmation = still_shape_confirmation(&moves, 10_000.0).unwrap();
        assert_eq!(confirmation.time_ms, 10_000.0);
        assert_eq!(confirmation.cursor_id, "ibeam");
        assert_eq!((confirmation.x, confirmation.y), (0.4, 0.5));
        moves.push(confirmation);

        let events = CursorEvents {
            moves,
            clicks: vec![],
        };
        let mut debounced = events.clone();
        debounced.stabilize_short_lived_cursor_shapes(None, SHORT_CURSOR_SHAPE_DEBOUNCE_MS);
        assert_eq!(debounced.moves[2].cursor_id, "ibeam");
        assert_eq!(debounced.moves[3].cursor_id, "ibeam");
        let mut held = events;
        held.hold_brief_cursor_shapes(None, MIN_VISIBLE_CURSOR_SHAPE_MS);
        assert_eq!(held.moves[2].cursor_id, "ibeam");
        assert_eq!(held.moves[3].cursor_id, "ibeam");
    }

    #[test]
    fn recordings_that_end_moving_get_no_closing_move() {
        let moving = [
            cursor_move(0.0, 0.2, "arrow"),
            cursor_move(500.0, 0.4, "ibeam"),
        ];
        assert!(still_shape_confirmation(&moving, 10_000.0).is_none());
        let unchanged = [
            cursor_move(0.0, 0.4, "arrow"),
            cursor_move(500.0, 0.4, "arrow"),
        ];
        assert!(still_shape_confirmation(&unchanged, 10_000.0).is_none());
        let shape_only = [
            cursor_move(0.0, 0.4, "arrow"),
            cursor_move(500.0, 0.4, "ibeam"),
        ];
        assert!(still_shape_confirmation(&shape_only, 500.0).is_none());
        assert!(still_shape_confirmation(&shape_only[..1], 10_000.0).is_none());
    }

    #[test]
    fn a_resting_pointer_slows_its_shape_checks_after_settling() {
        use super::{
            SETTLED_SHAPE_CHECK_INTERVAL, STATIONARY_SHAPE_CHECK_INTERVAL, STATIONARY_SHAPE_SETTLE,
            stationary_shape_check_interval,
        };
        use std::time::Duration;
        assert_eq!(
            stationary_shape_check_interval(Duration::ZERO),
            STATIONARY_SHAPE_CHECK_INTERVAL
        );
        assert_eq!(
            stationary_shape_check_interval(
                STATIONARY_SHAPE_SETTLE.saturating_sub(Duration::from_millis(1))
            ),
            STATIONARY_SHAPE_CHECK_INTERVAL
        );
        assert_eq!(
            stationary_shape_check_interval(STATIONARY_SHAPE_SETTLE),
            SETTLED_SHAPE_CHECK_INTERVAL
        );
    }

    #[test]
    fn a_still_pointer_checks_its_shape_only_when_the_check_is_due() {
        assert!(!should_sample_cursor_image(false, false, true, false));
        assert!(should_sample_cursor_image(false, false, true, true));
        assert!(should_sample_cursor_image(true, false, true, false));
        assert!(should_sample_cursor_image(false, true, true, false));
        assert!(should_sample_cursor_image(false, false, false, false));
    }

    #[test]
    fn a_shape_change_under_a_still_pointer_is_recorded_as_a_move() {
        assert!(records_cursor_move(false, Some("1"), "2"));
        assert!(!records_cursor_move(false, Some("1"), "1"));
        assert!(!records_cursor_move(false, None, "1"));
        assert!(records_cursor_move(true, Some("1"), "1"));
        assert!(records_cursor_move(true, None, "1"));
    }

    #[test]
    fn final_still_shape_confirmation_survives_incremental_flushes() {
        let outputs = IncrementalCaptureOutputs {
            cursor: Some(PathBuf::from("unused-cursor.json")),
            keyboard: None,
        };
        let mut flushed = FlushedEvents::default();
        let mut response = CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: vec![
                cursor_move(0.0, 0.2, "arrow"),
                cursor_move(500.0, 0.4, "arrow"),
            ],
            clicks: vec![],
            keyboard_presses: vec![],
        };

        flushed.take(&outputs, &mut response);
        response.push_move_deduped(
            cursor_move(3000.0, 0.4, "ibeam"),
            flushed.last_move.as_ref(),
        );

        let (prev, last) = flushed.trailing_move_pair(&response.moves).unwrap();
        let confirmation = still_shape_confirmation_pair(prev, last, 10_000.0).unwrap();
        assert_eq!(confirmation.time_ms, 10_000.0);
        assert_eq!(confirmation.cursor_id, "ibeam");

        flushed.take(&outputs, &mut response);
        assert!(response.moves.is_empty());
        let (prev, last) = flushed.trailing_move_pair(&response.moves).unwrap();
        let confirmation = still_shape_confirmation_pair(prev, last, 12_000.0).unwrap();
        assert_eq!(confirmation.time_ms, 12_000.0);
        assert_eq!(confirmation.cursor_id, "ibeam");
    }

    #[test]
    fn push_move_deduped_skips_subthreshold_jitter_across_flushes() {
        let mut response = CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        };
        let base = cursor_move(0.0, 0.2, "arrow");
        response.push_move_deduped(base.clone(), None);
        // Sub-threshold delta with matching cursor_id is skipped.
        response.push_move_deduped(cursor_move(16.0, 0.2 + 1e-4, "arrow"), None);
        assert_eq!(response.moves.len(), 1);

        // Same check holds against `last_flushed` once `response.moves` is drained.
        response.moves.clear();
        response.push_move_deduped(cursor_move(32.0, 0.2 + 1e-4, "arrow"), Some(&base));
        assert!(response.moves.is_empty());

        // Cursor shape change at the same position is still recorded.
        response.push_move_deduped(cursor_move(48.0, 0.2 + 1e-4, "ibeam"), Some(&base));
        assert_eq!(response.moves.len(), 1);
        assert_eq!(response.moves[0].cursor_id, "ibeam");
    }

    #[test]
    fn push_move_deduped_keeps_full_history_without_incremental_flush() {
        let mut response = CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        };
        let total = super::MAX_IN_MEMORY_CURSOR_MOVES + 64;
        for i in 0..total {
            // Alternate x across steps so consecutive moves always exceed MIN_CURSOR_MOVE_DELTA_SQ.
            let x = if i % 2 == 0 { 0.1 } else { 0.9 };
            response.push_move_deduped(cursor_move(i as f64 * 16.0, x, "arrow"), None);
        }
        assert_eq!(response.moves.len(), total);
        assert_eq!(response.moves.first().unwrap().time_ms, 0.0);
        assert_eq!(
            response.moves.last().unwrap().time_ms,
            (total - 1) as f64 * 16.0
        );
    }
}

#[cfg(test)]
mod key_change_tests {
    use super::*;
    use device_query::Keycode;

    fn press(key: &str, key_code: &str, down: bool) -> KeyPressEvent {
        KeyPressEvent {
            key: key.to_string(),
            key_code: key_code.to_string(),
            time_ms: 32.0,
            down,
        }
    }

    #[test]
    fn new_keys_go_down_in_held_order_before_released_keys_go_up() {
        let mut presses = vec![];
        push_key_changes(
            &[Keycode::A, Keycode::LShift],
            &[Keycode::LShift, Keycode::Space, Keycode::B],
            32.0,
            &mut presses,
        );
        assert_eq!(
            presses,
            vec![
                press("Space", "Space", true),
                press("b", "B", true),
                press("a", "A", false),
            ]
        );
    }

    #[test]
    fn a_private_interval_closes_only_recorded_key_downs_once() {
        let control = press("LControl", "LControl", true);
        let mut presses = vec![control.clone()];
        for code in ["LShift", "LControl", "LControl"] {
            release_recorded_key(code, 48.0, &mut presses, None);
        }
        assert_eq!(
            presses,
            vec![
                control.clone(),
                KeyPressEvent {
                    down: false,
                    time_ms: 48.0,
                    ..control
                },
            ]
        );
    }

    #[test]
    fn a_key_pressed_before_a_flush_is_still_released_once_after_it() {
        let control = press("LControl", "LControl", true);
        let outputs = IncrementalCaptureOutputs {
            cursor: None,
            keyboard: Some(PathBuf::from("unused-keyboard.json")),
        };
        let mut response = CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![control.clone()],
        };
        let mut flushed = FlushedEvents::default();
        let delta = flushed.take(&outputs, &mut response);
        assert_eq!(delta.keyboard_presses, vec![control.clone()]);
        assert!(response.keyboard_presses.is_empty());

        for code in ["LShift", "LControl", "LControl"] {
            release_recorded_key(
                code,
                48.0,
                &mut response.keyboard_presses,
                flushed.last_key_presses.get(code),
            );
        }
        let release = KeyPressEvent {
            down: false,
            time_ms: 48.0,
            ..control
        };
        assert_eq!(response.keyboard_presses, vec![release.clone()]);

        flushed.take(&outputs, &mut response);
        release_recorded_key(
            "LControl",
            64.0,
            &mut response.keyboard_presses,
            flushed.last_key_presses.get("LControl"),
        );
        assert!(response.keyboard_presses.is_empty());
        assert_eq!(flushed.last_key_presses.get("LControl"), Some(&release));
    }

    #[test]
    fn held_or_absent_keys_record_nothing() {
        let mut presses = vec![];
        push_key_changes(
            &[Keycode::LMeta, Keycode::A],
            &[Keycode::LMeta, Keycode::A],
            32.0,
            &mut presses,
        );
        push_key_changes(&[], &[], 48.0, &mut presses);
        assert!(presses.is_empty());
    }
}

#[cfg(test)]
mod input_epoch_tests {
    use super::*;

    #[test]
    fn primed_input_waits_for_the_gate_and_then_starts_at_the_arm_point() {
        let start_time = Timestamps::now();
        assert_eq!(input_epoch(None, start_time), Some(start_time.instant()));

        let gate = RecordingStartGate::new();
        assert_eq!(input_epoch(Some(&gate), start_time), None);

        let armed = Timestamps::now() + std::time::Duration::from_millis(250);
        gate.arm_at(armed);
        assert_eq!(input_epoch(Some(&gate), start_time), Some(armed.instant()));
    }

    #[test]
    fn an_arm_point_before_the_pipeline_epoch_is_clamped_to_it() {
        let gate = RecordingStartGate::new();
        gate.arm();
        let start_time = Timestamps::now() + std::time::Duration::from_millis(250);
        assert_eq!(
            input_epoch(Some(&gate), start_time),
            Some(start_time.instant())
        );
    }
}

#[cfg(test)]
mod incremental_writer_tests {
    use super::*;
    use cap_project::CursorEvents;
    use std::time::Duration;

    fn delta(events: std::ops::Range<usize>) -> IncrementalDelta {
        IncrementalDelta {
            moves: events
                .clone()
                .map(|i| CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: (i / 100).to_string(),
                    time_ms: i as f64 * 16.0,
                    x: i as f64 / 997.0,
                    y: 0.5,
                })
                .collect(),
            clicks: events
                .clone()
                .filter(|i| i % 10 == 0)
                .map(|i| CursorClickEvent {
                    active_modifiers: vec![],
                    cursor_num: 0,
                    cursor_id: "0".to_string(),
                    time_ms: i as f64 * 16.0,
                    down: i % 20 == 0,
                })
                .collect(),
            keyboard_presses: events
                .filter(|i| i % 10 == 5)
                .map(|i| KeyPressEvent {
                    key: "a".to_string(),
                    key_code: "KeyA".to_string(),
                    time_ms: i as f64 * 16.0,
                    down: i % 20 == 5,
                })
                .collect(),
        }
    }

    fn outputs(dir: &Path, name: &str) -> IncrementalCaptureOutputs {
        IncrementalCaptureOutputs {
            cursor: Some(dir.join(format!("{name}-cursor.json"))),
            keyboard: Some(dir.join(format!("{name}-keyboard.bin"))),
        }
    }

    /// Joins the writer, failing instead of hanging if it never finishes.
    fn finish_writer(writer: CursorFileWriter, delta: Option<IncrementalDelta>) -> Vec<PathBuf> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(writer.finish(delta));
        });
        rx.recv_timeout(Duration::from_secs(30))
            .expect("the cursor writer did not finish")
    }

    /// The files hold exactly the first `events` events, in the compact form
    /// of a single `CursorEvents` serialization and the usual keyboard binary.
    fn assert_files_hold(outputs: &IncrementalCaptureOutputs, events: usize) {
        let expected = delta(0..events);
        let cursor = outputs.cursor.as_ref().unwrap();
        // Reading a FIFO left in place would block instead of failing.
        assert!(std::fs::metadata(cursor).unwrap().is_file());
        assert_eq!(
            std::fs::read(cursor).unwrap(),
            serde_json::to_vec(&CursorEvents {
                clicks: expected.clicks.clone(),
                moves: expected.moves.clone(),
            })
            .unwrap()
        );
        let loaded = CursorEvents::load_from_file(cursor).unwrap();
        assert_eq!(loaded.moves, expected.moves);
        assert_eq!(loaded.clicks, expected.clicks);
        assert_eq!(
            std::fs::read(outputs.keyboard.as_ref().unwrap()).unwrap(),
            KeyboardEvents {
                presses: expected.keyboard_presses,
            }
            .to_bytes()
            .unwrap()
        );
    }

    #[test]
    fn flushed_events_hand_over_only_new_events() {
        let outputs = outputs(Path::new("unused"), "delta");
        let mut response = CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        };
        let mut flushed = FlushedEvents::default();
        let mut handed_over = IncrementalDelta::default();
        for range in [0..30, 30..30, 30..95] {
            let new = delta(range);
            response.moves.extend(new.moves);
            response.clicks.extend(new.clicks);
            response.keyboard_presses.extend(new.keyboard_presses);
            let taken = flushed.take(&outputs, &mut response);
            assert!(response.moves.is_empty());
            assert!(response.clicks.is_empty());
            assert!(response.keyboard_presses.is_empty());
            handed_over.moves.extend(taken.moves);
            handed_over.clicks.extend(taken.clicks);
            handed_over.keyboard_presses.extend(taken.keyboard_presses);
        }
        let expected = delta(0..95);
        assert_eq!(handed_over.moves, expected.moves);
        assert_eq!(handed_over.clicks, expected.clicks);
        assert_eq!(handed_over.keyboard_presses, expected.keyboard_presses);

        response.moves = expected.moves.clone();
        response.clicks = expected.clicks.clone();
        response.keyboard_presses = expected.keyboard_presses.clone();
        let mut cursor_only = FlushedEvents::default();
        let taken = cursor_only.take(
            &IncrementalCaptureOutputs {
                cursor: outputs.cursor.clone(),
                keyboard: None,
            },
            &mut response,
        );
        assert_eq!(taken.moves.len(), 95);
        assert!(response.moves.is_empty());
        assert!(taken.keyboard_presses.is_empty());
        assert_eq!(
            response.keyboard_presses.len(),
            expected.keyboard_presses.len()
        );
    }

    #[test]
    fn deltas_produce_the_compact_files_of_the_whole_recording() {
        let dir = tempfile::tempdir().unwrap();
        let outputs = outputs(dir.path(), "deltas");
        let mut files = IncrementalFiles::new(outputs.clone());

        files.flush(IncrementalDelta::default());
        assert_files_hold(&outputs, 0);
        assert_eq!(
            std::fs::read(outputs.cursor.as_ref().unwrap()).unwrap(),
            b"{\"clicks\":[],\"moves\":[]}"
        );

        for range in [0..1, 1..40, 40..41, 41..400] {
            files.flush(delta(range.clone()));
            assert_files_hold(&outputs, range.end);
        }
        assert!(!dir.path().join("deltas-cursor.json.tmp").exists());
        assert!(!dir.path().join("deltas-keyboard.bin.tmp").exists());
    }

    #[test]
    fn idle_flushes_skip_the_rewrite_and_failed_writes_retry() {
        let dir = tempfile::tempdir().unwrap();
        let idle = outputs(dir.path(), "idle");
        let mut files = IncrementalFiles::new(idle.clone());
        files.flush(delta(0..50));
        for path in [&idle.cursor, &idle.keyboard] {
            std::fs::remove_file(path.as_ref().unwrap()).unwrap();
        }
        files.flush(IncrementalDelta::default());
        assert!(!idle.cursor.as_ref().unwrap().exists());
        assert!(!idle.keyboard.as_ref().unwrap().exists());
        files.flush(delta(50..60));
        assert_files_hold(&idle, 60);

        let missing = dir.path().join("missing");
        let retry = outputs(&missing, "retry");
        let mut files = IncrementalFiles::new(retry.clone());
        files.flush(delta(0..20));
        assert!(!missing.exists());
        std::fs::create_dir(&missing).unwrap();
        files.flush(IncrementalDelta::default());
        assert_files_hold(&retry, 20);
    }

    #[test]
    fn writer_thread_produces_the_same_files_as_inline_flushes() {
        let dir = tempfile::tempdir().unwrap();

        let inline = outputs(dir.path(), "inline");
        let mut files = IncrementalFiles::new(inline.clone());
        files.flush(delta(0..10));
        files.flush(delta(10..500));

        let threaded = outputs(dir.path(), "threaded");
        let writer = CursorFileWriter::spawn(threaded.clone()).unwrap();
        writer.flush(delta(0..10));
        finish_writer(writer, Some(delta(10..500)));

        for (a, b) in [
            (&inline.cursor, &threaded.cursor),
            (&inline.keyboard, &threaded.keyboard),
        ] {
            let (a, b) = (a.as_ref().unwrap(), b.as_ref().unwrap());
            assert_eq!(std::fs::read(a).unwrap(), std::fs::read(b).unwrap());
        }
        assert_files_hold(&threaded, 500);
    }

    #[cfg(unix)]
    #[test]
    fn flushes_do_not_wait_for_a_blocked_writer() {
        use std::ffi::CString;
        use std::io::Read;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::OpenOptionsExt;
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        let outputs = IncrementalCaptureOutputs {
            cursor: Some(dir.path().join("cursor.json")),
            keyboard: Some(dir.path().join("keyboard.bin")),
        };
        // Opening a FIFO for writing blocks until a reader arrives, which
        // stands in for a stalled output volume.
        let fifo = dir.path().join("cursor.json.tmp");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);

        let writer = CursorFileWriter::spawn(outputs.clone()).unwrap();
        let started = Instant::now();
        for range in [0..10, 10..20, 20..30, 30..40] {
            writer.flush(delta(range));
        }
        assert!(writer.save_image(
            dir.path().join("cursor_0.png"),
            image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 80, 255])),
        ));
        assert!(started.elapsed() < Duration::from_millis(500));

        let mut drain = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let drainer = {
            let done = done.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while !done.load(Ordering::Acquire) {
                    if !matches!(drain.read(&mut buf), Ok(n) if n > 0) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            })
        };

        // The writer may have folded every queued delta into its stalled write,
        // which renames the FIFO itself into place once a reader arrives. Wait
        // for that rename before the last flush, so the last write always
        // replaces it with a regular file.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !outputs.cursor.as_ref().unwrap().exists() || fifo.exists() {
            assert!(
                Instant::now() < deadline,
                "the stalled write never completed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let unsaved = finish_writer(writer, Some(delta(40..50)));
        done.store(true, Ordering::Release);
        drainer.join().unwrap();

        assert!(unsaved.is_empty());
        assert!(dir.path().join("cursor_0.png").exists());
        assert_files_hold(&outputs, 50);
    }

    const KILL_CHILD_DIR: &str = "CAP_TEST_CURSOR_WRITER_KILL_DIR";
    const KILL_CHILD_BATCH: usize = 5_000;

    /// Rewrites the incremental files in a child process that is killed at
    /// arbitrary points, and checks that every kill leaves files the editor
    /// and recovery can read in full.
    #[test]
    fn a_writer_killed_mid_write_leaves_complete_files() {
        if let Some(dir) = std::env::var_os(KILL_CHILD_DIR) {
            let mut files = IncrementalFiles::new(outputs(Path::new(&dir), "killed"));
            for batch in 0.. {
                files.flush(delta(
                    batch * KILL_CHILD_BATCH..(batch + 1) * KILL_CHILD_BATCH,
                ));
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let outputs = outputs(dir.path(), "killed");
        let cursor = outputs.cursor.as_ref().unwrap();
        let keyboard = outputs.keyboard.as_ref().unwrap();
        for round in 0..12_u64 {
            let _ = std::fs::remove_file(cursor);
            let _ = std::fs::remove_file(keyboard);
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "cursor::incremental_writer_tests::a_writer_killed_mid_write_leaves_complete_files",
                    "--test-threads=1",
                ])
                .env(KILL_CHILD_DIR, dir.path())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            // Wait for a few rewrites of over a megabyte, so the kill lands
            // while a large file is being replaced.
            let deadline = Instant::now() + Duration::from_secs(60);
            while !std::fs::metadata(cursor).is_ok_and(|meta| meta.len() >= 2_000_000) {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    panic!("the child never wrote the cursor file");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(round * 7 % 40));
            child.kill().unwrap();
            child.wait().unwrap();

            let events = CursorEvents::load_from_file(cursor).unwrap();
            assert_eq!(events.moves.len() % KILL_CHILD_BATCH, 0);
            let expected = delta(0..events.moves.len());
            assert_eq!(events.moves, expected.moves);
            assert_eq!(events.clicks, expected.clicks);
            // The keyboard file is replaced after the cursor file, so a kill
            // between the two leaves it one flush behind.
            let presses = KeyboardEvents::load_from_file(keyboard).unwrap().presses;
            let behind = expected.keyboard_presses.len() - presses.len();
            assert!(behind == 0 || behind == KILL_CHILD_BATCH / 10);
            assert_eq!(presses[..], expected.keyboard_presses[..presses.len()]);
        }
    }

    #[test]
    fn unsaved_cursor_images_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let writer = CursorFileWriter::spawn(IncrementalCaptureOutputs {
            cursor: None,
            keyboard: None,
        })
        .unwrap();
        let missing = dir.path().join("missing").join("cursor_0.png");
        assert!(writer.save_image(
            missing.clone(),
            image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 80, 255])),
        ));
        let saved = dir.path().join("cursor_1.png");
        assert!(writer.save_image(
            saved.clone(),
            image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 80, 255])),
        ));
        assert_eq!(finish_writer(writer, None), vec![missing]);
        assert!(saved.exists());
    }

    #[test]
    fn cursor_images_are_retried_until_storage_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let writer = CursorFileWriter::spawn(IncrementalCaptureOutputs {
            cursor: None,
            keyboard: None,
        })
        .unwrap();
        let cursors_dir = dir.path().join("cursors");
        let path = cursors_dir.join("cursor_0.png");
        assert!(writer.save_image(
            path.clone(),
            image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 80, 255])),
        ));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!path.exists());
        std::fs::create_dir_all(&cursors_dir).unwrap();
        let deadline = Instant::now() + CURSOR_IMAGE_RETRY_INTERVAL * 3;
        while !path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(path.exists());
        assert!(finish_writer(writer, None).is_empty());
    }

    #[test]
    fn recorded_input_joins_the_saved_files_and_what_the_response_kept() {
        let dir = tempfile::tempdir().unwrap();
        let saved = outputs(dir.path(), "recorded");
        let mut files = IncrementalFiles::new(saved.clone());
        files.flush(delta(0..40));
        let unsaved = delta(40..50);
        let response = CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: unsaved.moves,
            clicks: unsaved.clicks,
            keyboard_presses: unsaved.keyboard_presses,
        };

        let recorded = recorded_input(
            &response,
            saved.cursor.as_deref(),
            saved.keyboard.as_deref(),
        );
        let expected = delta(0..50);
        assert_eq!(recorded.moves, expected.moves);
        assert_eq!(recorded.clicks, expected.clicks);
        assert_eq!(recorded.keyboard_presses, expected.keyboard_presses);

        // Outputs that were never written, or never configured, add nothing.
        let missing = outputs(&dir.path().join("missing"), "recorded");
        let alone = recorded_input(&response, missing.cursor.as_deref(), None);
        assert_eq!(alone.moves, response.moves);
        assert_eq!(alone.clicks, response.clicks);
        assert_eq!(alone.keyboard_presses, response.keyboard_presses);
    }
}

#[cfg(test)]
mod cursor_image_tests {
    use super::*;

    fn png(color: [u8; 4]) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba(color))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    fn cursor_data(image: Vec<u8>) -> CursorData {
        CursorData {
            image,
            hotspot: XY::new(0.0, 0.0),
            #[cfg(not(target_os = "macos"))]
            shape: None,
        }
    }

    fn empty_response() -> CursorActorResponse {
        CursorActorResponse {
            cursors: Cursors::default(),
            next_cursor_id: 0,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        }
    }

    #[test]
    fn target_cursor_rejects_other_displays_and_unavailable_positions() {
        let mut boundary = CursorBoundary::default();
        let mut response = empty_response();
        for position in [
            Some((-0.01, 0.5)),
            Some((0.5, -0.01)),
            Some((1.0, 0.5)),
            Some((0.5, 1.0)),
            Some((f64::NAN, 0.5)),
            None,
        ] {
            assert!(!boundary.includes(position, 10.0, &mut response, None));
        }
        assert_eq!(response.moves.len(), 1);
        let hidden = &response.moves[0];
        assert!(hidden.is_visibility_break());
        assert!(response.clicks.is_empty());
        assert!(response.cursors.is_empty());
        assert!(boundary.includes(Some((0.0, 0.0)), 30.0, &mut response, None));
        assert!(boundary.includes(Some((0.999, 0.999)), 40.0, &mut response, None));
        assert!(!boundary.accept_button_change(0, false));
        assert!(boundary.accept_button_change(0, true));
        assert!(boundary.accept_button_change(0, false));
        assert!(!boundary.includes(None, 50.0, &mut response, None));
        assert!(response.clicks.is_empty());
    }

    #[test]
    fn target_cursor_ends_a_drag_once_when_leaving_the_frame() {
        let mut boundary = CursorBoundary::default();
        let mut response = empty_response();
        assert!(boundary.includes(Some((0.5, 0.2)), 0.0, &mut response, None));
        response.moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "arrow".into(),
            time_ms: 0.0,
            x: 0.5,
            y: 0.2,
        });
        assert!(boundary.accept_button_change(1, true));
        assert!(!boundary.includes(Some((2.1, 0.6)), 10.0, &mut response, None));
        assert!(!boundary.includes(Some((2.2, 0.7)), 20.0, &mut response, None));
        assert_eq!(response.moves.len(), 2);
        assert!(response.moves[1].is_visibility_break());
        assert_eq!(response.clicks.len(), 1);
        let release = &response.clicks[0];
        assert!(!release.down);
        assert_eq!(release.cursor_id, "arrow");
        assert_eq!(release.cursor_num, 1);
        assert_eq!(release.time_ms, 10.0);
        assert!(boundary.includes(Some((0.2, 0.8)), 30.0, &mut response, None));
        assert!(!boundary.accept_button_change(1, false));
        assert!(boundary.accept_button_change(1, true));
    }

    #[test]
    fn target_cursor_keeps_the_flushed_cursor_when_leaving_after_a_flush() {
        let mut boundary = CursorBoundary::default();
        let mut response = empty_response();
        let mut flushed = FlushedEvents::default();
        let outputs = IncrementalCaptureOutputs {
            cursor: Some(PathBuf::from("unused-cursor.json")),
            keyboard: None,
        };
        assert!(boundary.includes(Some((0.5, 0.2)), 0.0, &mut response, None));
        response.moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "arrow".into(),
            time_ms: 0.0,
            x: 0.5,
            y: 0.2,
        });
        assert!(boundary.accept_button_change(1, true));
        flushed.take(&outputs, &mut response);
        assert!(response.moves.is_empty());

        assert!(!boundary.includes(
            Some((2.1, 0.6)),
            10.0,
            &mut response,
            flushed.last_move.as_ref(),
        ));
        assert_eq!(response.moves.len(), 1);
        assert!(response.moves[0].is_visibility_break());
        assert_eq!(response.moves[0].cursor_id, "arrow");
        assert_eq!(response.clicks.len(), 1);
        assert_eq!(response.clicks[0].cursor_id, "arrow");
        assert!(!response.clicks[0].down);
    }

    #[test]
    fn unrestricted_cursor_capture_remains_the_default() {
        assert_eq!(
            crate::CursorCaptureMode::default(),
            crate::CursorCaptureMode::Unrestricted
        );
    }

    #[test]
    fn button_changes_match_the_pairs_clicks_are_built_from() {
        assert!(!buttons_changed(
            &[false, false, false],
            &[false, false, false]
        ));
        assert!(buttons_changed(&[false, false], &[false, true]));
        assert!(buttons_changed(&[true], &[false]));
        // Clicks only compare buttons present in both samples.
        assert!(!buttons_changed(&[false], &[false, true]));
        assert!(!buttons_changed(&[], &[true]));
    }

    #[test]
    fn an_unchanged_cursor_image_reuses_its_id_without_hashing() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty_response();
        let mut last = None;
        let red = png([255, 0, 0, 255]);

        assert_eq!(
            cursor_id_for_image(
                cursor_data(red.clone()),
                &mut response,
                dir.path(),
                None,
                &mut last
            ),
            "0"
        );
        assert_eq!(response.cursors.len(), 1);

        // The hash path would register this image again; the fast path never looks.
        response.cursors.clear();
        assert_eq!(
            cursor_id_for_image(cursor_data(red), &mut response, dir.path(), None, &mut last),
            "0"
        );
        assert!(response.cursors.is_empty());
    }

    #[test]
    fn a_changed_cursor_image_gets_hashed_and_a_new_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty_response();
        let mut last = None;
        let red = png([255, 0, 0, 255]);
        let blue = png([0, 0, 255, 255]);

        for (image, expected) in [(red.clone(), "0"), (blue, "1"), (red, "0")] {
            assert_eq!(
                cursor_id_for_image(
                    cursor_data(image),
                    &mut response,
                    dir.path(),
                    None,
                    &mut last
                ),
                expected
            );
        }
        assert_eq!(response.cursors.len(), 2);
        assert!(dir.path().join("cursor_0.png").exists());
        assert!(dir.path().join("cursor_1.png").exists());
    }

    #[test]
    fn identical_images_with_different_hotspots_keep_distinct_cursor_ids() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty_response();
        let mut last = None;
        let image = png([255, 0, 0, 255]);
        let origin = XY::new(0.0, 0.0);
        let horizontal = XY::new(0.5, 0.0);
        let vertical = XY::new(0.0, 0.5);

        for reset_cache in [false, true] {
            for (hotspot, expected) in [
                (origin, "0"),
                (horizontal, "1"),
                (vertical, "2"),
                (origin, "0"),
            ] {
                if reset_cache {
                    last = None;
                }
                let mut data = cursor_data(image.clone());
                data.hotspot = hotspot;
                let id = cursor_id_for_image(data, &mut response, dir.path(), None, &mut last);
                assert_eq!(id, expected);
                let recorded = response
                    .cursors
                    .values()
                    .find(|cursor| cursor.id.to_string() == id)
                    .unwrap();
                assert_eq!(recorded.hotspot, hotspot);
            }
        }
        assert_eq!(response.cursors.len(), 3);
        assert_eq!(response.next_cursor_id, 3);
        for cursor in response.cursors.values() {
            assert_eq!(
                std::fs::read(dir.path().join(&cursor.file_name)).unwrap(),
                image
            );
        }
    }

    #[test]
    fn a_cursor_image_that_fails_to_decode_is_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty_response();
        let mut last = None;

        let id = cursor_id_for_image(
            cursor_data(b"not an image".to_vec()),
            &mut response,
            dir.path(),
            None,
            &mut last,
        );
        assert_eq!(id, "0");
        assert!(response.cursors.is_empty());
        assert!(last.is_none());
    }

    #[test]
    fn a_cursor_image_that_fails_to_save_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty_response();
        let mut last = None;
        let red = png([255, 0, 0, 255]);

        // A directory at the cursor's path makes the PNG write fail.
        let cursor_path = dir.path().join("cursor_0.png");
        std::fs::create_dir(&cursor_path).unwrap();
        cursor_id_for_image(
            cursor_data(red.clone()),
            &mut response,
            dir.path(),
            None,
            &mut last,
        );
        assert!(response.cursors.is_empty());
        assert!(last.is_none());

        std::fs::remove_dir(&cursor_path).unwrap();
        assert_eq!(
            cursor_id_for_image(cursor_data(red), &mut response, dir.path(), None, &mut last),
            "0"
        );
        assert_eq!(response.cursors.len(), 1);
        assert!(cursor_path.is_file());
    }
}

/// The input a recorder recorded, for tests. With incremental output the
/// recorder drains what it saved out of its response, so the saved files
/// hold the recording and the response keeps only what it could not save.
#[cfg(test)]
pub(crate) fn recorded_input(
    response: &CursorActorResponse,
    cursor_file: Option<&Path>,
    keyboard_file: Option<&Path>,
) -> CursorActorResponse {
    let mut recorded = response.clone();
    if let Some(path) = cursor_file.filter(|path| path.is_file()) {
        let saved = cap_project::CursorEvents::load_from_file(path).unwrap();
        recorded.moves = saved.moves;
        recorded.moves.extend_from_slice(&response.moves);
        recorded.clicks = saved.clicks;
        recorded.clicks.extend_from_slice(&response.clicks);
    }
    if let Some(path) = keyboard_file.filter(|path| path.is_file()) {
        recorded.keyboard_presses = KeyboardEvents::load_from_file(path).unwrap().presses;
        recorded
            .keyboard_presses
            .extend_from_slice(&response.keyboard_presses);
    }
    recorded
}

/// Real input for the input recorder's stop cut tests. It goes into the
/// session that runs the tests, so it is only sent when
/// `CAP_REQUIRE_INPUT_INJECTION` is set (CI sets it); without it the tests
/// send nothing and check only what needs no injected input.
#[cfg(all(test, windows))]
pub(crate) mod test_input {
    use super::CursorActorResponse;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::Duration;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
        MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput, VK_F20,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CURSORINFO, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetCursorInfo, GetCursorPos, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
        SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    use windows::core::{PCWSTR, w};

    pub(crate) const REQUIRE_VAR: &str = "CAP_REQUIRE_INPUT_INJECTION";

    pub(crate) fn injection_required() -> bool {
        std::env::var_os(REQUIRE_VAR).is_some()
    }

    fn mouse(dx: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn key(flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_F20,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn send(inputs: &[INPUT]) -> usize {
        unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize }
    }

    unsafe extern "system" fn target_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// A small topmost window of the test's own under the pointer, shown
    /// without activation, so the injected clicks land on it and nothing
    /// else.
    fn click_target() -> Option<HWND> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(PCWSTR::null()).ok()?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(target_proc),
                hInstance: instance,
                lpszClassName: w!("CapInputRecorderTestTarget"),
                ..Default::default()
            };
            // Registered once per process; a second registration fails and
            // the class is reused.
            RegisterClassW(&class);
            let mut at = POINT::default();
            GetCursorPos(&mut at).ok()?;
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("CapInputRecorderTestTarget"),
                w!(""),
                WS_POPUP,
                at.x - 100,
                at.y - 100,
                200,
                200,
                None,
                None,
                Some(instance),
                None,
            )
            .ok()?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Some(hwnd)
        }
    }

    fn pump() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    // Two 10 ms sleeps can line up with a single 16 ms recorder poll on a
    // coarse Windows clock. Keep each input state visible across polls.
    const INPUT_HOLD: Duration = Duration::from_millis(40);

    pub(crate) struct Injector {
        stop: Arc<AtomicBool>,
        sent: Arc<AtomicUsize>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Injector {
        pub(crate) fn start_if_required() -> Option<Self> {
            if !injection_required() {
                eprintln!(
                    "{REQUIRE_VAR} not set: no input is injected; checking only what needs none"
                );
                return None;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let sent = Arc::new(AtomicUsize::new(0));
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let thread = std::thread::spawn({
                let stop = stop.clone();
                let sent = sent.clone();
                move || {
                    let target = click_target();
                    ready_tx.send(target.is_some()).ok();
                    let Some(target) = target else {
                        return;
                    };
                    let down = [
                        mouse(6, MOUSEEVENTF_MOVE),
                        mouse(0, MOUSEEVENTF_MIDDLEDOWN),
                        key(KEYBD_EVENT_FLAGS(0)),
                    ];
                    let up = [
                        mouse(0, MOUSEEVENTF_MIDDLEUP),
                        key(KEYEVENTF_KEYUP),
                        mouse(-6, MOUSEEVENTF_MOVE),
                    ];
                    while !stop.load(Ordering::Relaxed) {
                        for inputs in [&down, &up] {
                            sent.fetch_add(send(inputs), Ordering::Relaxed);
                            pump();
                            std::thread::sleep(INPUT_HOLD);
                        }
                    }
                    unsafe { DestroyWindow(target).ok() };
                }
            });
            assert!(
                ready_rx.recv().unwrap_or(false),
                "{REQUIRE_VAR} is set but the test's click target window could not be created"
            );
            Some(Self {
                stop,
                sent,
                thread: Some(thread),
            })
        }

        /// Stops sending and returns how many inputs the system accepted.
        pub(crate) fn stop(mut self) -> usize {
            self.halt();
            self.sent.load(Ordering::Relaxed)
        }

        fn halt(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                thread.join().ok();
            }
        }
    }

    impl Drop for Injector {
        fn drop(&mut self) {
            self.halt();
        }
    }

    /// The recorder only records input while the session shows a cursor; a
    /// session with no mouse attached hides it until mouse input arrives.
    pub(crate) fn cursor_shown() -> bool {
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetCursorInfo(&mut info) }.is_ok() && !info.hCursor.is_invalid()
    }

    /// With injection required, the cursor must be shown and every kind of
    /// injected input must have been recorded before the request.
    pub(crate) fn assert_injected_input_recorded(
        response: &CursorActorResponse,
        shown: bool,
        sent: usize,
    ) {
        assert!(
            shown,
            "{REQUIRE_VAR} is set but the session shows no cursor, so the recorder records nothing"
        );
        assert!(
            !response.moves.is_empty()
                && !response.clicks.is_empty()
                && !response.keyboard_presses.is_empty(),
            "input injected before the request must be recorded ({sent} inputs sent): {}",
            summary(response)
        );
    }

    fn late(times: impl Iterator<Item = f64>, limit_ms: f64) -> Vec<f64> {
        times.filter(|time| *time > limit_ms).collect()
    }

    /// Every move, click and key press is stamped at or before `limit_ms`.
    pub(crate) fn assert_recorded_by(
        moves: &[cap_project::CursorMoveEvent],
        clicks: &[cap_project::CursorClickEvent],
        presses: &[cap_project::KeyPressEvent],
        limit_ms: f64,
    ) {
        let late_moves = late(moves.iter().map(|event| event.time_ms), limit_ms);
        let late_clicks = late(clicks.iter().map(|event| event.time_ms), limit_ms);
        let late_presses = late(presses.iter().map(|event| event.time_ms), limit_ms);
        assert!(
            late_moves.is_empty() && late_clicks.is_empty() && late_presses.is_empty(),
            "input past the request plus one poll ({limit_ms:.1} ms): moves {late_moves:?}, \
             clicks {late_clicks:?}, keys {late_presses:?}"
        );
    }

    pub(crate) fn assert_response_recorded_by(response: &CursorActorResponse, limit_ms: f64) {
        assert_recorded_by(
            &response.moves,
            &response.clicks,
            &response.keyboard_presses,
            limit_ms,
        );
    }

    pub(crate) fn last_event_ms(response: &CursorActorResponse) -> Option<f64> {
        response
            .moves
            .iter()
            .map(|event| event.time_ms)
            .chain(response.clicks.iter().map(|event| event.time_ms))
            .chain(response.keyboard_presses.iter().map(|event| event.time_ms))
            .reduce(f64::max)
    }

    pub(crate) fn summary(response: &CursorActorResponse) -> String {
        format!(
            "{} moves, {} clicks, {} keys, last event {:?} ms",
            response.moves.len(),
            response.clicks.len(),
            response.keyboard_presses.len(),
            last_event_ms(response)
        )
    }
}

#[cfg(all(test, windows))]
mod stop_cut_input_tests {
    use super::test_input::{
        Injector, assert_injected_input_recorded, assert_response_recorded_by, cursor_shown,
        last_event_ms, summary,
    };
    use super::*;
    use crate::output_pipeline::StopCut;
    use crate::sources::screen_capture::ScreenCaptureTarget;
    use std::time::Duration;

    fn spawn(dir: &Path, start_time: Timestamps) -> CursorActor {
        let display = scap_targets::Display::primary();
        let crop_bounds = ScreenCaptureTarget::Display { id: display.id() }
            .cursor_crop()
            .expect("the primary display has bounds");
        spawn_cursor_recorder(
            CursorCaptureTarget {
                crop_bounds,
                limit_to_target: false,
                display,
                window: None,
                frame_size: None,
            },
            dir.join("cursors"),
            Cursors::default(),
            0,
            start_time,
            None,
            IncrementalCaptureOutputs {
                cursor: Some(dir.join("cursor.json")),
                keyboard: Some(dir.join(cap_project::KEYBOARD_EVENTS_FILE_NAME)),
            },
            true,
        )
    }

    /// What a recorder from `spawn` recorded: the files it wrote, plus
    /// anything it could not save and handed back in its response.
    fn recorded_in(dir: &Path, response: &CursorActorResponse) -> CursorActorResponse {
        recorded_input(
            response,
            Some(dir.join("cursor.json").as_path()),
            Some(dir.join(cap_project::KEYBOARD_EVENTS_FILE_NAME).as_path()),
        )
    }

    fn ms_since(epoch: Instant, at: Instant) -> f64 {
        at.saturating_duration_since(epoch).as_secs_f64() * 1000.0
    }

    /// The user asks to stop while the Stop itself is held up: the input
    /// recorder ends on its own, without its stop token, and keeps no move,
    /// click or key press past the request plus one poll, in its response
    /// or in the files it wrote.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_stop_cut_ends_input_recording_at_the_stop_request() {
        let dir = tempfile::tempdir().unwrap();
        let input = Injector::start_if_required();
        let start_time = Timestamps::now();
        let cut = StopCut::default();
        let actor = cut
            .clone()
            .scope(async { spawn(dir.path(), start_time) })
            .await;

        tokio::time::sleep(Duration::from_millis(800)).await;
        let shown = cursor_shown();
        assert!(cut.mark());
        let request = cut.instant().unwrap();
        // Neither the stop token nor `CursorActor::stop` is used: the
        // recorder has to see the request itself, while input keeps coming.
        let response = tokio::time::timeout(Duration::from_secs(5), actor.rx.clone())
            .await
            .expect("the input recorder kept running after the stop request")
            .unwrap();
        let ended = request.elapsed();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let sent = input.map(Injector::stop);

        let limit = request.checked_add(STOP_CUT_INPUT_TOLERANCE).unwrap();
        let limit_ms = ms_since(start_time.instant(), limit);
        // Incremental output drains what it saved out of the response, so
        // the files hold the recording and the response keeps nothing.
        assert!(
            response.moves.is_empty()
                && response.clicks.is_empty()
                && response.keyboard_presses.is_empty(),
            "saved input is also kept in the response: {}",
            summary(&response)
        );
        let recorded = recorded_in(dir.path(), &response);
        assert_response_recorded_by(&recorded, limit_ms);

        eprintln!(
            "input recorder: ended {ended:?} after the request at {:.1} ms; {}; injected {sent:?}; \
             cursor shown {shown}",
            ms_since(start_time.instant(), request),
            summary(&recorded),
        );
        assert!(
            ended < Duration::from_secs(1),
            "the recorder ended {ended:?} after the request"
        );
        if let Some(sent) = sent {
            assert_injected_input_recorded(&recorded, shown, sent);
        }
    }

    /// The mirror: with the cut never marked the recorder keeps recording
    /// until it is stopped.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_stop_cut_unmarked_keeps_input_recording_until_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let input = Injector::start_if_required();
        let start_time = Timestamps::now();
        let cut = StopCut::default();
        let mut actor = cut
            .clone()
            .scope(async { spawn(dir.path(), start_time) })
            .await;

        assert!(
            tokio::time::timeout(Duration::from_millis(800), actor.rx.clone())
                .await
                .is_err(),
            "the recorder ended with no stop request"
        );
        let shown = cursor_shown();
        let stopped_ms = ms_since(start_time.instant(), Instant::now());
        tokio::task::block_in_place(|| actor.stop());
        let response = actor.rx.clone().await.unwrap();
        let sent = input.map(Injector::stop);
        let recorded = recorded_in(dir.path(), &response);

        assert!(cut.instant().is_none());
        eprintln!(
            "input recorder, no request: stopped at {stopped_ms:.1} ms; {}; injected {sent:?}; \
             cursor shown {shown}",
            summary(&recorded),
        );
        if let Some(sent) = sent {
            assert_injected_input_recorded(&recorded, shown, sent);
            let last = last_event_ms(&recorded).expect("input was recorded");
            assert!(
                last >= stopped_ms - 100.0,
                "input is recorded until the recorder is stopped: last event {last:.1} ms, \
                 stopped at {stopped_ms:.1} ms"
            );
        }
    }

    /// The closing still-shape move of a recording that ends on a shape
    /// change under a still pointer is stamped no later than the request
    /// plus one poll, however late the recorder stopped.
    #[test]
    fn late_stop_cut_stamps_the_closing_still_shape_at_the_stop_request() {
        let epoch = Instant::now();
        let cut = StopCut::default();
        let unmarked = epoch.checked_add(Duration::from_secs(5)).unwrap();
        assert_eq!(input_stop_instant(Some(&cut), unmarked), unmarked);
        assert_eq!(input_stop_instant(None, unmarked), unmarked);

        std::thread::sleep(Duration::from_millis(300));
        assert!(cut.mark());
        let request = cut.instant().unwrap();
        let stopped_at = request.checked_add(Duration::from_secs(90)).unwrap();
        let closing = input_stop_instant(Some(&cut), stopped_at);
        let limit = request.checked_add(STOP_CUT_INPUT_TOLERANCE).unwrap();
        assert_eq!(closing, limit);

        let at = |time_ms: f64, cursor_id: &str| CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: cursor_id.to_string(),
            time_ms,
            x: 0.5,
            y: 0.5,
        };
        let request_ms = ms_since(epoch, request);
        let moves = [at(request_ms - 200.0, "0"), at(request_ms - 100.0, "1")];
        let confirmation = still_shape_confirmation(&moves, ms_since(epoch, closing))
            .expect("a shape change under a still pointer is confirmed at the stop");
        assert!(confirmation.time_ms <= ms_since(epoch, limit));
        assert!(
            still_shape_confirmation(&moves, ms_since(epoch, stopped_at))
                .is_some_and(|late| late.time_ms > ms_since(epoch, limit)),
            "without the cut the closing move would land at the late stop"
        );
    }
}
