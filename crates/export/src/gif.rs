use cap_project::XY;
use cap_rendering::{ProjectUniforms, RenderSegment, RenderedFrame};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc};
use tracing::trace;

use crate::{ExportError, ExporterBase, mp4::TemporaryExportOutput};

pub const DEFAULT_GIF_QUALITY: u8 = 90;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Type)]
pub struct GifQuality {
    /// Encoding quality from 1-100 (default: 90)
    pub quality: Option<u8>,
    /// Whether to prioritize speed over quality (default: false)
    pub fast: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Type)]
pub struct GifExportSettings {
    pub fps: u32,
    pub resolution_base: XY<u32>,
    pub quality: Option<GifQuality>,
}

impl Default for GifExportSettings {
    fn default() -> Self {
        Self {
            fps: 30,
            resolution_base: XY { x: 1920, y: 1080 },
            quality: None,
        }
    }
}

impl GifExportSettings {
    pub async fn export(
        self,
        base: ExporterBase,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        use cap_utils::operation_diagnostics::{Field, observe};
        observe(
            "export_gif",
            &[
                Field::number("requested_fps", self.fps as u64),
                Field::number("requested_width", self.resolution_base.x as u64),
                Field::number("requested_height", self.resolution_base.y as u64),
                Field::identifier(
                    "resource",
                    cap_utils::operation_diagnostics::resource_id(&base.project_path),
                ),
                Field::number(
                    "source_width",
                    base.render_constants.options.screen_size.x as u64,
                ),
                Field::number(
                    "source_height",
                    base.render_constants.options.screen_size.y as u64,
                ),
                Field::number("source_segments", base.segments.len() as u64),
                Field::number("clips", base.project_config.clips.len() as u64),
                Field::flag("captions", base.project_config.captions.is_some()),
                Field::flag("streaming_audio", base.streaming_audio.is_some()),
            ],
            self.export_inner(base, on_progress),
        )
        .await
    }

    async fn export_inner(
        self,
        base: ExporterBase,
        mut on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let meta = &base.studio_meta;

        let (tx_image_data, mut video_rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(8);

        let fps = self.fps;

        let output_size = ProjectUniforms::get_output_size(
            &base.render_constants.options,
            &base.project_config,
            self.resolution_base,
        );

        let mut gif_output_path = base.output_path.clone();
        let temporary_output = if let Some(path) = &base.reserved_encoder_path {
            crate::check_reserved_path(path).map_err(|error| error.to_string())?;
            None
        } else {
            gif_output_path.set_extension("gif");
            if let Some(parent) = gif_output_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            Some(TemporaryExportOutput::stage(&gif_output_path)?)
        };

        trace!(
            "Creating GIF encoder at path '{}'",
            gif_output_path.display()
        );

        // Create GIF encoder with quality settings
        let quality = self
            .quality
            .map(|q| cap_enc_gif::GifQuality {
                quality: q.quality.unwrap_or(DEFAULT_GIF_QUALITY),
                fast: q.fast.unwrap_or(false),
            })
            .unwrap_or_default();

        let encoder_path = base
            .reserved_encoder_path
            .as_deref()
            .or_else(|| temporary_output.as_deref().map(AsRef::as_ref))
            .unwrap_or(&gif_output_path);
        let gif_encoder = cap_enc_gif::GifEncoderWrapper::new_with_quality(
            encoder_path,
            output_size.0,
            output_size.1,
            fps,
            quality,
        )
        .map_err(|e| format!("Failed to create GIF encoder: {e}"))?;

        let sample_timing = base.sample_timing.clone();
        let reserved_encoder_path = base.reserved_encoder_path.clone();
        let encoder_output = temporary_output.clone();
        let encoder_thread = tokio::task::spawn_blocking(move || {
            let _output_guard = encoder_output;
            let _reserved_encoder_guard = reserved_encoder_path;
            let mut gif_encoder = gif_encoder;
            let mut frame_count = 0u32;
            let row_bytes = (output_size.0 as usize).saturating_mul(4);
            let height = output_size.1 as usize;
            let dedup_enabled = sample_timing.is_none();
            let mut dedup = GifFrameDeduplicator::new(fps, row_bytes, height);

            let mut emit_gif_frame = |data: Arc<Vec<u8>>, stride: usize, pts: f64| {
                let add_result = match Arc::try_unwrap(data) {
                    Ok(owned) => gif_encoder.add_frame_owned_at_pts(owned, stride, pts),
                    Err(shared) => gif_encoder.add_frame_at_pts(&shared, stride, pts),
                };
                add_result
                    .map_err(|e| ExportError::Other(format!("Failed to add frame to GIF: {e}")))
            };

            while let Some((frame, _frame_number)) = video_rx.blocking_recv() {
                if !(on_progress)(frame_count) {
                    return Err(ExportError::Other("Export cancelled".to_string()));
                }

                let stride = frame.padded_bytes_per_row as usize;
                if dedup_enabled {
                    dedup.push(frame_count, frame.data, stride, &mut emit_gif_frame)?;
                } else {
                    let pts = f64::from(frame_count) / f64::from(fps);
                    emit_gif_frame(frame.data, stride, pts)?;
                }

                if sample_timing
                    .as_ref()
                    .is_some_and(|timing| timing.is_cancelled())
                {
                    return Err(ExportError::Other("Export cancelled".into()));
                }
                frame_count += 1;
                if let Some(timing) = &sample_timing {
                    timing.record_frame(frame.frame_number);
                }
            }

            if dedup_enabled {
                dedup.finish(&mut emit_gif_frame)?;
            }

            if let Err(e) = gif_encoder.finish() {
                return Err(ExportError::Other(format!("Failed to finish GIF: {e}")));
            }

            Ok(())
        })
        .then(|f| async {
            f.map_err(|e| e.to_string())
                .and_then(|v| v.map_err(|v| v.to_string()))
        });

        let render_video_task = cap_rendering::render_video_to_channel(
            &base.render_constants,
            &base.project_config,
            tx_image_data,
            &base.recording_meta,
            meta,
            base.segments
                .iter()
                .map(|s| RenderSegment {
                    cursor: s.cursor.clone(),
                    hover_changes: s.hover_changes.clone(),
                    keyboard: s.keyboard.clone(),
                    decoders: s.decoders.clone(),
                    render_display: true,
                })
                .collect(),
            fps,
            self.resolution_base,
            &base.recordings,
            base.sample_windows.clone(),
            true,
        )
        .then(|f| async { f.map_err(|v| v.to_string()) });

        let (encoder, render) = tokio::join!(encoder_thread, render_video_task);
        encoder?;
        render?;
        base.finish_video_output(gif_output_path, temporary_output)
    }
}

struct GifRunState {
    first_idx: u32,
    last_idx: u32,
    data: Arc<Vec<u8>>,
    stride: usize,
}

struct GifFrameDeduplicator {
    fps: u32,
    row_bytes: usize,
    height: usize,
    prev_emitted: Option<(u32, Arc<Vec<u8>>, usize)>,
    current_run: Option<GifRunState>,
}

impl GifFrameDeduplicator {
    fn new(fps: u32, row_bytes: usize, height: usize) -> Self {
        Self {
            fps: fps.max(1),
            row_bytes,
            height,
            prev_emitted: None,
            current_run: None,
        }
    }

    fn pts(&self, frame_idx: u32) -> f64 {
        f64::from(frame_idx) / f64::from(self.fps)
    }

    fn push<E>(
        &mut self,
        frame_idx: u32,
        data: Arc<Vec<u8>>,
        stride: usize,
        mut emit: impl FnMut(Arc<Vec<u8>>, usize, f64) -> Result<(), E>,
    ) -> Result<(), E> {
        if let Some(run) = self.current_run.as_mut() {
            if rgba_frames_equal(
                &run.data,
                run.stride,
                &data,
                stride,
                self.row_bytes,
                self.height,
            ) {
                run.last_idx = frame_idx;
                return Ok(());
            }
            let finished = self.current_run.take().unwrap();
            let pts = self.pts(finished.first_idx);
            if finished.last_idx > finished.first_idx {
                self.prev_emitted = Some((
                    finished.first_idx,
                    Arc::clone(&finished.data),
                    finished.stride,
                ));
            } else {
                self.prev_emitted = None;
            }
            emit(finished.data, finished.stride, pts)?;
        }
        self.current_run = Some(GifRunState {
            first_idx: frame_idx,
            last_idx: frame_idx,
            data,
            stride,
        });
        Ok(())
    }

    fn finish<E>(
        &mut self,
        mut emit: impl FnMut(Arc<Vec<u8>>, usize, f64) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(run) = self.current_run.take() else {
            return Ok(());
        };
        // gifski derives the final frame's delay from the preceding timestamp
        // interval, so emit a penultimate anchor 1/fps before the last frame
        // whenever deduplication collapsed frames immediately before the tail.
        if run.last_idx > run.first_idx {
            emit(Arc::clone(&run.data), run.stride, self.pts(run.first_idx))?;
            if run.first_idx + 1 < run.last_idx {
                emit(
                    Arc::clone(&run.data),
                    run.stride,
                    self.pts(run.last_idx - 1),
                )?;
            }
            emit(run.data, run.stride, self.pts(run.last_idx))?;
        } else {
            if let Some((prev_idx, prev_data, prev_stride)) = self.prev_emitted.take()
                && prev_idx + 1 < run.first_idx
            {
                emit(prev_data, prev_stride, self.pts(run.first_idx - 1))?;
            }
            emit(run.data, run.stride, self.pts(run.first_idx))?;
        }
        Ok(())
    }
}

fn rgba_frames_equal(
    a: &Arc<Vec<u8>>,
    a_stride: usize,
    b: &Arc<Vec<u8>>,
    b_stride: usize,
    row_bytes: usize,
    height: usize,
) -> bool {
    if Arc::ptr_eq(a, b) && a_stride == b_stride {
        return true;
    }
    if height == 0 || row_bytes == 0 {
        return true;
    }
    let a_min = a_stride
        .saturating_mul(height.saturating_sub(1))
        .saturating_add(row_bytes);
    let b_min = b_stride
        .saturating_mul(height.saturating_sub(1))
        .saturating_add(row_bytes);
    if a.len() < a_min || b.len() < b_min {
        return false;
    }
    if a_stride == row_bytes && b_stride == row_bytes {
        return a[..row_bytes * height] == b[..row_bytes * height];
    }
    for y in 0..height {
        let a_start = y * a_stride;
        let b_start = y * b_stride;
        if a[a_start..a_start + row_bytes] != b[b_start..b_start + row_bytes] {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder;
    use std::io::BufReader;

    fn solid_rgba(width: u32, height: u32, rgba: [u8; 4]) -> Arc<Vec<u8>> {
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            buf.extend_from_slice(&rgba);
        }
        Arc::new(buf)
    }

    fn decode_gif_duration_ms(path: &std::path::Path) -> u64 {
        let file = std::fs::File::open(path).unwrap();
        let decoder = image::codecs::gif::GifDecoder::new(BufReader::new(file)).unwrap();
        decoder
            .into_frames()
            .collect_frames()
            .unwrap()
            .into_iter()
            .map(|frame| {
                let (num, den) = frame.delay().numer_denom_ms();
                u64::from(num) / u64::from(den.max(1))
            })
            .sum()
    }

    #[test]
    fn dedup_preserves_duration_for_static_tail_and_unique_final_frame() {
        let width = 16u32;
        let height = 16u32;
        let fps = 30u32;
        let stride = (width * 4) as usize;
        let red = solid_rgba(width, height, [220, 40, 40, 255]);
        let blue = solid_rgba(width, height, [40, 80, 220, 255]);

        let dir = tempfile::tempdir().unwrap();

        let static_path = dir.path().join("static-tail.gif");
        let mut enc =
            cap_enc_gif::GifEncoderWrapper::new(&static_path, width, height, fps).unwrap();
        let mut dedup = GifFrameDeduplicator::new(fps, stride, height as usize);
        let mut emit_enc = |data: Arc<Vec<u8>>, s: usize, pts: f64| match Arc::try_unwrap(data) {
            Ok(owned) => enc.add_frame_owned_at_pts(owned, s, pts),
            Err(shared) => enc.add_frame_at_pts(&shared, s, pts),
        };
        for idx in 0..30u32 {
            dedup.push(idx, red.clone(), stride, &mut emit_enc).unwrap();
        }
        dedup.finish(&mut emit_enc).unwrap();
        enc.finish().unwrap();
        let static_ms = decode_gif_duration_ms(&static_path);
        assert!(
            (950..=1050).contains(&static_ms),
            "expected ~1000ms for 30 static frames at 30fps, got {static_ms}ms"
        );

        let unique_end_path = dir.path().join("unique-end.gif");
        let mut enc =
            cap_enc_gif::GifEncoderWrapper::new(&unique_end_path, width, height, fps).unwrap();
        let mut dedup = GifFrameDeduplicator::new(fps, stride, height as usize);
        let mut emit_enc = |data: Arc<Vec<u8>>, s: usize, pts: f64| match Arc::try_unwrap(data) {
            Ok(owned) => enc.add_frame_owned_at_pts(owned, s, pts),
            Err(shared) => enc.add_frame_at_pts(&shared, s, pts),
        };
        for idx in 0..29u32 {
            dedup.push(idx, red.clone(), stride, &mut emit_enc).unwrap();
        }
        dedup.push(29, blue, stride, &mut emit_enc).unwrap();
        dedup.finish(&mut emit_enc).unwrap();
        enc.finish().unwrap();
        let unique_end_ms = decode_gif_duration_ms(&unique_end_path);
        assert!(
            (950..=1050).contains(&unique_end_ms),
            "expected ~1000ms for 29 held + 1 unique final frame at 30fps, got {unique_end_ms}ms"
        );

        let mut dedup = GifFrameDeduplicator::new(fps, stride, height as usize);
        let mut owned_deliveries = 0usize;
        for idx in 0..5u32 {
            let unique = solid_rgba(width, height, [(idx * 40) as u8, 100, 200, 255]);
            dedup
                .push(idx, unique, stride, |data, _, _| -> Result<(), ()> {
                    assert!(
                        Arc::try_unwrap(data).is_ok(),
                        "unique motion frames must be handed off without cloning"
                    );
                    owned_deliveries += 1;
                    Ok(())
                })
                .unwrap();
        }
        dedup
            .finish(|data, _, _| -> Result<(), ()> {
                assert!(
                    Arc::try_unwrap(data).is_ok(),
                    "final unique motion frame must be handed off without cloning"
                );
                owned_deliveries += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(owned_deliveries, 5);
    }
}
