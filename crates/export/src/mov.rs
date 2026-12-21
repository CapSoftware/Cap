use cap_enc_ffmpeg::{mov::MOVFile, prores::ProResEncoder};
use cap_media_info::{RawVideoFormat, VideoInfo};
use cap_project::XY;
use cap_rendering::{ProjectUniforms, RenderSegment, RenderedFrame};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc, time::Duration};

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

            let mut reusable_frame = ReusableRgbaFrame::new(output_size.0, output_size.1);
            let mut frame_count = 0;

            while let Some((frame, _)) = video_rx.blocking_recv() {
                if !on_progress(frame_count) {
                    return Err(ExportError::Other("Export cancelled".to_string()));
                }

                let mut ffmpeg_frame = reusable_frame
                    .prepare(&frame)
                    .map_err(|e| ExportError::Other(format!("Failed to prepare frame: {e}")))?;
                let encoded_frame = if sample_timing.is_some() {
                    frame_count
                } else {
                    frame.frame_number
                };
                let timestamp = Duration::from_secs_f64(encoded_frame as f64 / fps as f64);

                mov_encoder
                    .queue_video_frame(&mut ffmpeg_frame, timestamp)
                    .map_err(|e| ExportError::Other(format!("Failed to encode MOV frame: {e}")))?;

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

struct LastRgbaSource {
    data: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
}

impl LastRgbaSource {
    fn from_frame(frame: &RenderedFrame) -> Self {
        Self {
            data: Arc::clone(&frame.data),
            width: frame.width,
            height: frame.height,
            padded_bytes_per_row: frame.padded_bytes_per_row,
        }
    }

    fn matches(&self, frame: &RenderedFrame) -> bool {
        Arc::ptr_eq(&self.data, &frame.data)
            && self.width == frame.width
            && self.height == frame.height
            && self.padded_bytes_per_row == frame.padded_bytes_per_row
    }
}

struct ReusableRgbaFrame {
    cached: ffmpeg::frame::Video,
    width: u32,
    height: u32,
    last_source: Option<LastRgbaSource>,
    #[cfg(test)]
    copies: u64,
    #[cfg(test)]
    reuses: u64,
}

impl ReusableRgbaFrame {
    fn new(width: u32, height: u32) -> Self {
        Self {
            cached: ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, width, height),
            width,
            height,
            last_source: None,
            #[cfg(test)]
            copies: 0,
            #[cfg(test)]
            reuses: 0,
        }
    }

    fn prepare(&mut self, frame: &RenderedFrame) -> Result<ffmpeg::frame::Video, String> {
        let same_as_last = self
            .last_source
            .as_ref()
            .is_some_and(|last| last.matches(frame));

        if !same_as_last {
            let writable = unsafe { ffmpeg::ffi::av_frame_is_writable(self.cached.as_mut_ptr()) };
            if writable == 0 {
                self.cached =
                    ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, self.width, self.height);
            }
            fill_rgba_frame(&mut self.cached, frame)?;
            self.last_source = Some(LastRgbaSource::from_frame(frame));
            #[cfg(test)]
            {
                self.copies += 1;
            }
        } else {
            #[cfg(test)]
            {
                self.reuses += 1;
            }
        }

        let mut shallow = ffmpeg::frame::Video::empty();
        let ret = unsafe { ffmpeg::ffi::av_frame_ref(shallow.as_mut_ptr(), self.cached.as_ptr()) };
        if ret < 0 {
            return Err(format!("av_frame_ref failed with status {ret}"));
        }
        Ok(shallow)
    }
}

fn fill_rgba_frame(
    ffmpeg_frame: &mut ffmpeg::frame::Video,
    frame: &RenderedFrame,
) -> Result<(), String> {
    let dst_stride = ffmpeg_frame.stride(0);
    let src_stride = frame.padded_bytes_per_row as usize;
    let row_bytes = (frame.width * 4) as usize;

    for row in 0..frame.height as usize {
        let src_start = row * src_stride;
        let dst_start = row * dst_stride;

        if src_start + row_bytes > frame.data.len()
            || dst_start + row_bytes > ffmpeg_frame.data_mut(0).len()
        {
            return Err("Frame buffer bounds exceeded".to_string());
        }

        ffmpeg_frame.data_mut(0)[dst_start..dst_start + row_bytes]
            .copy_from_slice(&frame.data[src_start..src_start + row_bytes]);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reusable_rgba_frame_skips_copies_and_respects_writability() {
        ffmpeg::init().unwrap();
        let width = 8u32;
        let height = 4u32;
        let stride = width * 4;
        let buf_a = Arc::new(vec![0x11u8; (stride * height) as usize]);
        let buf_b = Arc::new(vec![0xDDu8; (stride * height) as usize]);
        let buf_c = Arc::new(vec![0x66u8; (stride * height) as usize]);

        let make_frame = |data: Arc<Vec<u8>>, frame_number: u32| RenderedFrame {
            data,
            width,
            height,
            padded_bytes_per_row: stride,
            frame_number,
            target_time_ns: u64::from(frame_number) * 16_666_667,
        };

        let mut reusable = ReusableRgbaFrame::new(width, height);
        let f0 = reusable
            .prepare(&make_frame(Arc::clone(&buf_a), 0))
            .unwrap();
        let f1 = reusable
            .prepare(&make_frame(Arc::clone(&buf_a), 1))
            .unwrap();
        let f2 = reusable
            .prepare(&make_frame(Arc::clone(&buf_a), 2))
            .unwrap();

        assert_eq!(reusable.copies, 1);
        assert_eq!(reusable.reuses, 2);
        assert_eq!(f0.data(0).as_ptr(), f1.data(0).as_ptr());
        assert_eq!(f1.data(0).as_ptr(), f2.data(0).as_ptr());

        drop(f0);
        drop(f1);
        let f3 = reusable
            .prepare(&make_frame(Arc::clone(&buf_b), 3))
            .unwrap();
        assert_eq!(reusable.copies, 2);
        assert_eq!(reusable.reuses, 2);
        assert_ne!(f2.data(0).as_ptr(), f3.data(0).as_ptr());
        assert_eq!(f2.data(0)[0], 0x11);
        assert_eq!(f3.data(0)[0], 0xDD);

        drop(f2);
        drop(f3);
        let cached_ptr_before = reusable.cached.data(0).as_ptr();
        let f4 = reusable.prepare(&make_frame(buf_c, 4)).unwrap();
        assert_eq!(reusable.copies, 3);
        assert_eq!(f4.data(0).as_ptr(), cached_ptr_before);
        assert_eq!(f4.data(0)[0], 0x66);
    }
}
