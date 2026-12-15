use cap_enc_ffmpeg::{mov::MOVFile, prores::ProResEncoder};
use cap_media_info::{RawVideoFormat, VideoInfo};
use cap_project::XY;
use cap_rendering::{ProjectUniforms, RenderSegment, RenderedFrame};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, time::Duration};

use crate::{ExportError, ExporterBase, mp4::TemporaryExportOutput};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Type)]
pub struct MovExportSettings {
    pub fps: u32,
    pub resolution_base: XY<u32>,
    #[serde(default)]
    pub cursor_only: bool,
}

impl MovExportSettings {
    pub async fn export(
        self,
        base: ExporterBase,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        use cap_utils::operation_diagnostics::{Field, observe};
        observe(
            "export_mov",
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
        if self.fps == 0 {
            return Err("Export frame rate must be at least 1 fps".to_string());
        }
        let meta = &base.studio_meta;

        let (tx_image_data, mut video_rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(4);
        let fps = self.fps;

        let output_size = ProjectUniforms::get_output_size(
            &base.render_constants.options,
            &base.project_config,
            self.resolution_base,
        );

        let mut mov_output_path = base.output_path.clone();
        let reserved_encoder_path = base.reserved_encoder_path.clone();
        let temporary_output = if reserved_encoder_path.is_some() {
            None
        } else {
            mov_output_path.set_extension("mov");
            if let Some(parent) = mov_output_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            Some(TemporaryExportOutput::stage(&mov_output_path)?)
        };
        let encoder_output_path = temporary_output
            .as_ref()
            .map_or_else(|| mov_output_path.clone(), |output| output.to_path_buf());
        let encoder_temporary_output = temporary_output.clone();

        let video_info =
            VideoInfo::from_raw(RawVideoFormat::Rgba, output_size.0, output_size.1, fps);

        let sample_timing = base.sample_timing.clone();
        let encoder_thread = tokio::task::spawn_blocking(move || {
            let _temporary_output_guard = encoder_temporary_output;
            if let Some(path) = &reserved_encoder_path {
                crate::check_reserved_path(path)?;
            }
            let mut mov_encoder = MOVFile::init_with_reserved_path(
                encoder_output_path,
                reserved_encoder_path.as_deref(),
                |output| ProResEncoder::builder(video_info).build(output),
            )
            .map_err(|e| ExportError::Other(format!("Failed to create MOV encoder: {e}")))?;

            let mut reusable_frame = ffmpeg::frame::Video::new(
                ffmpeg::format::Pixel::RGBA,
                output_size.0,
                output_size.1,
            );
            let mut frame_count = 0;

            while let Some((frame, _)) = video_rx.blocking_recv() {
                if !on_progress(frame_count) {
                    return Err(ExportError::Other("Export cancelled".to_string()));
                }

                let changed = update_rgba_frame(
                    &mut reusable_frame,
                    &frame,
                    self.cursor_only && frame_count > 0,
                )
                .map_err(|e| ExportError::Other(format!("Failed to prepare frame: {e}")))?;
                let encoded_frame = if sample_timing.is_some() {
                    frame_count
                } else {
                    frame.frame_number
                };
                let timestamp = Duration::from_secs_f64(encoded_frame as f64 / fps as f64);

                let encode_error =
                    |e| ExportError::Other(format!("Failed to encode MOV frame: {e}"));
                if changed
                    || !mov_encoder
                        .try_repeat_video_frame(timestamp)
                        .map_err(encode_error)?
                {
                    mov_encoder
                        .queue_video_frame(&mut reusable_frame, timestamp)
                        .map_err(encode_error)?;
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

            mov_encoder
                .finish()
                .map_err(|e| ExportError::Other(format!("Failed to finish MOV: {e}")))?;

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
                    render_display: !self.cursor_only,
                })
                .collect(),
            fps,
            self.resolution_base,
            &base.recordings,
            base.sample_windows.clone(),
            false,
        )
        .then(|f| async { f.map_err(|v| v.to_string()) });

        let (encoder_result, render_result) = tokio::join!(encoder_thread, render_video_task);
        encoder_result?;
        render_result?;
        base.finish_video_output(mov_output_path, temporary_output)
    }
}

fn update_rgba_frame(
    ffmpeg_frame: &mut ffmpeg::frame::Video,
    frame: &RenderedFrame,
    compare_previous: bool,
) -> Result<bool, String> {
    let dst_stride = ffmpeg_frame.stride(0);
    let src_stride = frame.padded_bytes_per_row as usize;
    let row_bytes = frame.width as usize * 4;
    if frame.width != ffmpeg_frame.width()
        || frame.height != ffmpeg_frame.height()
        || src_stride < row_bytes
        || dst_stride < row_bytes
    {
        return Err("Frame buffer dimensions do not match".into());
    }
    let mut changed = !compare_previous;
    for row in 0..frame.height as usize {
        let src_start = row * src_stride;
        let dst_start = row * dst_stride;
        let src = frame
            .data
            .get(src_start..src_start + row_bytes)
            .ok_or("Frame buffer bounds exceeded")?;
        let dst = ffmpeg_frame
            .data_mut(0)
            .get_mut(dst_start..dst_start + row_bytes)
            .ok_or("Frame buffer bounds exceeded")?;
        if changed || src != dst {
            dst.copy_from_slice(src);
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn compares_only_visible_rgba_including_alpha() {
        let mut buffer = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, 2, 2);
        let mut frame = RenderedFrame {
            width: 2,
            height: 2,
            padded_bytes_per_row: 12,
            data: Arc::new(vec![0; 20]),
            frame_number: 0,
            target_time_ns: 0,
        };
        assert!(update_rgba_frame(&mut buffer, &frame, false).unwrap());
        Arc::make_mut(&mut frame.data)[9] = 1;
        assert!(!update_rgba_frame(&mut buffer, &frame, true).unwrap());
        Arc::make_mut(&mut frame.data)[19] = 255;
        assert!(update_rgba_frame(&mut buffer, &frame, true).unwrap());
        assert_eq!(buffer.data(0)[buffer.stride(0) + 7], 255);
        assert!(!update_rgba_frame(&mut buffer, &frame, true).unwrap());
        Arc::make_mut(&mut frame.data).truncate(19);
        assert!(update_rgba_frame(&mut buffer, &frame, true).is_err());
    }
}
