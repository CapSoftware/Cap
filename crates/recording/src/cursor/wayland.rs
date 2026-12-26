//! Studio's cursor track on Wayland. A Wayland app cannot read the pointer
//! outside its own windows, but the ScreenCast portal can send the cursor
//! with each PipeWire buffer instead of drawing it into the video (cursor
//! mode "metadata"). The capture thread turns that metadata into
//! [`WaylandCursorSample`]s and this recorder writes them as the same cursor
//! moves and cursor images the other platforms record. Clicks and keys have
//! no such source on Wayland, so none are recorded.

use super::{
    CURSOR_FLUSH_INTERVAL_SECS, CursorActor, CursorActorResponse, CursorData, CursorFileWriter,
    Cursors, FlushedEvents, IncrementalCaptureOutputs, IncrementalFiles,
    MAX_IN_MEMORY_CURSOR_MOVES, cursor_id_for_image, input_epoch, still_shape_confirmation_pair,
};
use crate::RecordingStartGate;
use cap_project::{CursorMoveEvent, XY};
use cap_timestamp::Timestamps;
use futures::FutureExt;
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// A cursor image from the portal: straight RGBA rows and the hotspot in
/// image pixels. An empty image is the portal's hidden cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct WaylandCursorImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub hotspot: (f64, f64),
}

/// What one PipeWire buffer said about the cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct WaylandCursorSample {
    pub at: Instant,
    /// Where the hotspot is, as a fraction of the recorded frame (it can be
    /// outside 0..1 for an area recording). `None` while the pointer is off
    /// the shared stream.
    pub position: Option<(f64, f64)>,
    /// A new cursor image, sent only when it changed.
    pub image: Option<WaylandCursorImage>,
}

pub type WaylandCursorSender = Sender<WaylandCursorSample>;
pub type WaylandCursorReceiver = Receiver<WaylandCursorSample>;

pub fn channel() -> (WaylandCursorSender, WaylandCursorReceiver) {
    std::sync::mpsc::channel()
}

/// A fully transparent pixel, drawn while the pointer is hidden or off the
/// shared stream, so playback shows no cursor there instead of a stale one.
fn hidden_cursor() -> CursorData {
    cursor_data(&WaylandCursorImage {
        width: 1,
        height: 1,
        rgba: vec![0; 4],
        hotspot: (0.0, 0.0),
    })
    .expect("a 1x1 image encodes")
}

fn cursor_data(image: &WaylandCursorImage) -> Option<CursorData> {
    let rgba = image::RgbaImage::from_raw(image.width, image.height, image.rgba.clone())?;
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;
    Some(CursorData {
        image: png.into_inner(),
        hotspot: XY::new(
            image.hotspot.0 / f64::from(image.width),
            image.hotspot.1 / f64::from(image.height),
        ),
        shape: None,
    })
}

struct TrackBuilder {
    position: Option<(f64, f64)>,
    on_stream: bool,
    image: Option<WaylandCursorImage>,
    cursor_id: Option<String>,
    hidden_id: Option<String>,
    last_written: Option<((f64, f64), String)>,
    last_cursor_image: Option<(Vec<u8>, [u64; 2], String)>,
}

impl TrackBuilder {
    fn new() -> Self {
        Self {
            position: None,
            on_stream: false,
            image: None,
            cursor_id: None,
            hidden_id: None,
            last_written: None,
            last_cursor_image: None,
        }
    }

    /// Before the start cue nothing is written; only the latest state is kept.
    fn hold(&mut self, sample: WaylandCursorSample) {
        self.on_stream = sample.position.is_some();
        if sample.position.is_some() {
            self.position = sample.position;
        }
        if let Some(image) = sample.image
            && self.image.as_ref() != Some(&image)
        {
            self.cursor_id = None;
            self.image = Some(image);
        }
    }

    /// The portal sends the cursor only when it changes, so the state held
    /// before the start cue is written at time zero.
    fn arm(
        &mut self,
        at: Instant,
        response: &mut CursorActorResponse,
        cursors_dir: &std::path::Path,
        writer: Option<&CursorFileWriter>,
    ) {
        let position = self.on_stream.then_some(self.position).flatten();
        self.apply(
            WaylandCursorSample {
                at,
                position,
                image: None,
            },
            0.0,
            response,
            cursors_dir,
            writer,
        );
    }

    fn hidden_id(
        &mut self,
        response: &mut CursorActorResponse,
        cursors_dir: &std::path::Path,
        writer: Option<&CursorFileWriter>,
    ) -> String {
        if self.hidden_id.is_none() {
            self.hidden_id = Some(cursor_id_for_image(
                hidden_cursor(),
                response,
                cursors_dir,
                writer,
                &mut self.last_cursor_image,
            ));
        }
        self.hidden_id.clone().expect("set above")
    }

    fn apply(
        &mut self,
        sample: WaylandCursorSample,
        time_ms: f64,
        response: &mut CursorActorResponse,
        cursors_dir: &std::path::Path,
        writer: Option<&CursorFileWriter>,
    ) {
        if let Some(image) = sample.image
            && self.image.as_ref() != Some(&image)
        {
            self.cursor_id = None;
            self.image = Some(image);
        }
        self.on_stream = sample.position.is_some();
        if sample.position.is_some() {
            self.position = sample.position;
        }
        let visible = sample.position.is_some()
            && self
                .image
                .as_ref()
                .is_some_and(|image| image.width > 0 && image.height > 0);

        let id = if visible {
            if self.cursor_id.is_none()
                && let Some(data) = self.image.as_ref().and_then(cursor_data)
            {
                self.cursor_id = Some(cursor_id_for_image(
                    data,
                    response,
                    cursors_dir,
                    writer,
                    &mut self.last_cursor_image,
                ));
            }
            self.cursor_id.clone()
        } else if self.position.is_some() {
            // Hidden, or off the stream: keep the last place, draw nothing.
            Some(self.hidden_id(response, cursors_dir, writer))
        } else {
            None
        };

        let (Some(id), Some((x, y))) = (id, self.position) else {
            return;
        };
        if self
            .last_written
            .as_ref()
            .is_some_and(|(position, written)| *position == (x, y) && *written == id)
        {
            return;
        }
        // Playback shows the first move from time zero, so a pointer that only
        // came onto the stream after the start is hidden until then.
        if self.last_written.is_none() && time_ms > 0.0 {
            let hidden = self.hidden_id(response, cursors_dir, writer);
            if hidden != id {
                response.moves.push(CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: hidden,
                    time_ms: 0.0,
                    x,
                    y,
                });
            }
        }
        self.last_written = Some(((x, y), id.clone()));
        response.moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: id,
            time_ms,
            x,
            y,
        });
    }
}

/// Records the cursor track of one Wayland segment from `samples`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_wayland_cursor_recorder(
    samples: WaylandCursorReceiver,
    cursors_dir: PathBuf,
    prev_cursors: Cursors,
    next_cursor_id: u32,
    start_time: Timestamps,
    start_gate: Option<RecordingStartGate>,
    incremental_outputs: IncrementalCaptureOutputs,
) -> CursorActor {
    let stop_token = CancellationToken::new();
    let (tx, rx) = oneshot::channel();
    let (stop_wakeup_tx, stop_wakeup_rx) = std::sync::mpsc::channel::<()>();

    let scope = crate::output_pipeline::PipelineBuildScope::current();
    if let Some(scope) = &scope {
        scope.register_token(stop_token.clone());
    }
    let completion = scope.map(|scope| scope.task_completion());
    let stop_token_child = stop_token.child_token();
    let thread = std::thread::spawn(move || {
        let _completion = completion;
        if let Err(error) = std::fs::create_dir_all(&cursors_dir) {
            tracing::error!(%error, "Failed to create the cursors folder");
        }
        let mut response = CursorActorResponse {
            cursors: prev_cursors,
            next_cursor_id,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        };
        let has_incremental_outputs = incremental_outputs.cursor.is_some();
        let writer = CursorFileWriter::spawn(incremental_outputs.clone())
            .inspect_err(|e| tracing::error!("Failed to start cursor writer, writing inline: {e}"))
            .ok();
        let mut inline_files = IncrementalFiles::new(incremental_outputs.clone());
        let mut flushed = FlushedEvents::default();
        let mut last_flush = Instant::now();
        let flush_interval = Duration::from_secs(CURSOR_FLUSH_INTERVAL_SECS);
        let mut track = TrackBuilder::new();
        let mut samples_seen = 0_u64;
        let mut armed = false;

        let mut drain = |response: &mut CursorActorResponse, track: &mut TrackBuilder| {
            let Some(epoch) = input_epoch(start_gate.as_ref(), start_time) else {
                for sample in samples.try_iter() {
                    samples_seen += 1;
                    track.hold(sample);
                }
                return;
            };
            if !armed {
                armed = true;
                track.arm(epoch, response, &cursors_dir, writer.as_ref());
            }
            for sample in samples.try_iter() {
                samples_seen += 1;
                let time_ms = sample.at.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
                track.apply(sample, time_ms, response, &cursors_dir, writer.as_ref());
            }
        };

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
            drain(&mut response, &mut track);
            let cursor_buffer_full = response.moves.len() >= MAX_IN_MEMORY_CURSOR_MOVES;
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
        drain(&mut response, &mut track);

        if samples_seen == 0 {
            tracing::warn!("The screen capture portal sent no cursor metadata");
        }
        tracing::info!(
            samples = samples_seen,
            moves = response.moves.len(),
            cursors = response.cursors.len(),
            "Wayland cursor recorder done"
        );

        let stopped_at = Instant::now();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn arrow(color: u8) -> WaylandCursorImage {
        WaylandCursorImage {
            width: 2,
            height: 4,
            rgba: [color, color, color, 255].repeat(8),
            hotspot: (1.0, 2.0),
        }
    }

    fn sample(
        position: Option<(f64, f64)>,
        image: Option<WaylandCursorImage>,
    ) -> WaylandCursorSample {
        WaylandCursorSample {
            at: Instant::now(),
            position,
            image,
        }
    }

    fn empty() -> CursorActorResponse {
        CursorActorResponse {
            cursors: Cursors::new(),
            next_cursor_id: 0,
            moves: vec![],
            clicks: vec![],
            keyboard_presses: vec![],
        }
    }

    #[test]
    fn portal_samples_become_moves_with_one_image_per_shape() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty();
        let mut track = TrackBuilder::new();
        let steps = [
            (sample(Some((0.25, 0.5)), Some(arrow(0))), 0.0),
            (sample(Some((0.25, 0.5)), None), 10.0),
            (sample(Some((0.5, 0.75)), None), 20.0),
            (sample(Some((0.5, 0.75)), Some(arrow(255))), 30.0),
            (sample(Some((0.5, 0.75)), Some(arrow(0))), 40.0),
        ];
        for (sample, time) in steps {
            track.apply(sample, time, &mut response, dir.path(), None);
        }
        let moves: Vec<_> = response
            .moves
            .iter()
            .map(|m| (m.time_ms, m.x, m.y, m.cursor_id.clone()))
            .collect();
        assert_eq!(
            moves,
            vec![
                (0.0, 0.25, 0.5, "0".to_string()),
                (20.0, 0.5, 0.75, "0".to_string()),
                (30.0, 0.5, 0.75, "1".to_string()),
                (40.0, 0.5, 0.75, "0".to_string()),
            ]
        );
        assert_eq!(response.cursors.len(), 2);
        let first = response.cursors.values().find(|c| c.id == 0).unwrap();
        assert_eq!((first.hotspot.x, first.hotspot.y), (0.5, 0.5));
        assert!(dir.path().join(&first.file_name).exists());
    }

    #[test]
    fn a_pointer_off_the_stream_or_hidden_is_drawn_as_nothing_at_its_last_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty();
        let mut track = TrackBuilder::new();
        track.apply(
            sample(Some((0.1, 0.2)), Some(arrow(0))),
            0.0,
            &mut response,
            dir.path(),
            None,
        );
        track.apply(sample(None, None), 5.0, &mut response, dir.path(), None);
        track.apply(
            sample(Some((0.3, 0.4)), None),
            9.0,
            &mut response,
            dir.path(),
            None,
        );
        let hidden = WaylandCursorImage {
            width: 0,
            height: 0,
            rgba: vec![],
            hotspot: (0.0, 0.0),
        };
        track.apply(
            sample(Some((0.3, 0.4)), Some(hidden)),
            12.0,
            &mut response,
            dir.path(),
            None,
        );
        let ids: Vec<_> = response
            .moves
            .iter()
            .map(|m| (m.time_ms, m.x, m.cursor_id.clone()))
            .collect();
        assert_eq!(
            ids,
            vec![
                (0.0, 0.1, "0".to_string()),
                (5.0, 0.1, "1".to_string()),
                (9.0, 0.3, "0".to_string()),
                (12.0, 0.3, "1".to_string()),
            ]
        );
        let hidden = response.cursors.values().find(|c| c.id == 1).unwrap();
        let image = image::open(dir.path().join(&hidden.file_name))
            .unwrap()
            .into_rgba8();
        assert_eq!(image.dimensions(), (1, 1));
        assert_eq!(image.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn the_start_writes_the_held_cursor_only_while_it_is_on_the_stream() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty();
        let mut track = TrackBuilder::new();
        track.hold(sample(Some((0.4, 0.6)), Some(arrow(0))));
        track.arm(Instant::now(), &mut response, dir.path(), None);
        assert_eq!(response.moves.len(), 1);
        assert_eq!(
            (
                response.moves[0].time_ms,
                response.moves[0].x,
                response.moves[0].y
            ),
            (0.0, 0.4, 0.6)
        );
        let shown = response.moves[0].cursor_id.clone();
        assert_eq!(
            response
                .cursors
                .values()
                .find(|c| c.id.to_string() == shown)
                .unwrap()
                .hotspot
                .x,
            0.5
        );

        // The pointer came onto the stream and left again before the start:
        // the first move draws nothing at its last place.
        let mut response = empty();
        let mut track = TrackBuilder::new();
        track.hold(sample(Some((0.4, 0.6)), Some(arrow(0))));
        track.hold(sample(None, None));
        track.arm(Instant::now(), &mut response, dir.path(), None);
        assert_eq!(response.moves.len(), 1);
        let hidden = &response.moves[0].cursor_id;
        let cursor = response
            .cursors
            .values()
            .find(|c| &c.id.to_string() == hidden)
            .unwrap();
        let image = image::open(dir.path().join(&cursor.file_name))
            .unwrap()
            .into_rgba8();
        assert_eq!(image.dimensions(), (1, 1));
        assert_eq!(image.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn a_pointer_that_enters_after_the_start_is_hidden_until_it_does() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty();
        let mut track = TrackBuilder::new();
        track.arm(Instant::now(), &mut response, dir.path(), None);
        assert!(response.moves.is_empty());
        track.apply(
            sample(Some((0.3, 0.7)), Some(arrow(0))),
            500.0,
            &mut response,
            dir.path(),
            None,
        );
        let moves: Vec<_> = response
            .moves
            .iter()
            .map(|m| (m.time_ms, m.x, m.y))
            .collect();
        assert_eq!(moves, vec![(0.0, 0.3, 0.7), (500.0, 0.3, 0.7)]);
        let first = response
            .cursors
            .values()
            .find(|c| c.id.to_string() == response.moves[0].cursor_id)
            .unwrap();
        let image = image::open(dir.path().join(&first.file_name))
            .unwrap()
            .into_rgba8();
        assert_eq!(image.dimensions(), (1, 1));
        assert_ne!(response.moves[0].cursor_id, response.moves[1].cursor_id);
    }

    #[test]
    fn nothing_is_written_before_the_first_image_and_position() {
        let dir = tempfile::tempdir().unwrap();
        let mut response = empty();
        let mut track = TrackBuilder::new();
        track.apply(
            sample(None, Some(arrow(0))),
            0.0,
            &mut response,
            dir.path(),
            None,
        );
        assert!(response.moves.is_empty());
        track.apply(
            sample(Some((0.5, 0.5)), None),
            3.0,
            &mut response,
            dir.path(),
            None,
        );
        let times: Vec<_> = response.moves.iter().map(|m| m.time_ms).collect();
        assert_eq!(times, vec![0.0, 3.0]);
    }

    #[test]
    fn the_recorder_writes_the_track_it_was_sent() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let start = Timestamps::now();
        let cursor_file = dir.path().join("cursor.json");
        let mut actor = spawn_wayland_cursor_recorder(
            rx,
            dir.path().join("cursors"),
            Cursors::new(),
            0,
            start,
            None,
            IncrementalCaptureOutputs {
                cursor: Some(cursor_file.clone()),
                keyboard: None,
            },
        );
        tx.send(sample(Some((0.2, 0.3)), Some(arrow(0)))).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        tx.send(sample(Some((0.6, 0.7)), None)).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        actor.stop();
        let response = futures::executor::block_on(actor.rx.clone()).unwrap();
        // Incremental output drains the track to disk instead of keeping a
        // second copy in memory, and the sidecar keeps that file as is.
        assert!(response.moves.is_empty());
        assert!(response.clicks.is_empty());
        let written = cap_project::CursorEvents::load_from_file(&cursor_file).unwrap();
        // The first sample came after the start, so a hidden move at time
        // zero comes before it.
        let points: Vec<_> = written.moves.iter().map(|m| (m.x, m.y)).collect();
        assert_eq!(points, vec![(0.2, 0.3), (0.2, 0.3), (0.6, 0.7)]);
        assert_eq!(written.moves[0].time_ms, 0.0);
        assert!(written.moves[2].time_ms >= written.moves[1].time_ms);
        assert!(written.clicks.is_empty());
    }
}
