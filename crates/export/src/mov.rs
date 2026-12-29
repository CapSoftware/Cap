use cap_enc_ffmpeg::{
    mov::MOVFile,
    prores::{DirtyRect, ProResEncoder},
};
use cap_media_info::{RawVideoFormat, VideoInfo};
use cap_project::XY;
use cap_rendering::{ProjectUniforms, RenderSegment, RenderedFrame, RenderedVideoFrame};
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

        let (tx_image_data, mut video_rx) =
            tokio::sync::mpsc::channel::<(RenderedVideoFrame, u32)>(4);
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

            let mut prev_full_frame: Option<RenderedFrame> = None;
            let mut frame_count = 0;

            while let Some((video_frame, _)) = video_rx.blocking_recv() {
                if !on_progress(frame_count) {
                    return Err(ExportError::Other("Export cancelled".to_string()));
                }

                let frame_number = match &video_frame {
                    RenderedVideoFrame::Full(frame)
                    | RenderedVideoFrame::DirtyRect { frame, .. } => frame.frame_number,
                    RenderedVideoFrame::RepeatPrevious { frame_number }
                    | RenderedVideoFrame::EmptyTransparent { frame_number } => *frame_number,
                };
                let encoded_frame = if sample_timing.is_some() {
                    frame_count
                } else {
                    frame_number
                };
                let timestamp = Duration::from_secs_f64(encoded_frame as f64 / fps as f64);

                match video_frame {
                    RenderedVideoFrame::EmptyTransparent { .. } => {
                        prev_full_frame = None;
                        mov_encoder
                            .queue_empty_transparent_frame(timestamp)
                            .map_err(|e| {
                                ExportError::Other(format!("Failed to encode MOV frame: {e}"))
                            })?;
                    }
                    RenderedVideoFrame::RepeatPrevious { .. } => {
                        mov_encoder.queue_repeated_frame(timestamp).map_err(|e| {
                            ExportError::Other(format!("Failed to encode MOV frame: {e}"))
                        })?;
                    }
                    RenderedVideoFrame::DirtyRect { frame, dirty_rect } => {
                        if frame.width != output_size.0 || frame.height != output_size.1 {
                            return Err(ExportError::Other(
                                "Frame buffer bounds exceeded".to_string(),
                            ));
                        }
                        prev_full_frame = None;
                        mov_encoder
                            .queue_rgba_dirty_rect(
                                &frame.data,
                                frame.padded_bytes_per_row as usize,
                                DirtyRect {
                                    x: dirty_rect.x,
                                    y: dirty_rect.y,
                                    width: dirty_rect.width,
                                    height: dirty_rect.height,
                                },
                                timestamp,
                            )
                            .map_err(|e| {
                                ExportError::Other(format!("Failed to encode MOV frame: {e}"))
                            })?;
                    }
                    RenderedVideoFrame::Full(frame) => {
                        if frame.width != output_size.0 || frame.height != output_size.1 {
                            return Err(ExportError::Other(
                                "Frame buffer bounds exceeded".to_string(),
                            ));
                        }
                        if prev_full_frame
                            .as_ref()
                            .is_some_and(|prev| frames_rgba_equal(prev, &frame))
                        {
                            mov_encoder.queue_repeated_frame(timestamp).map_err(|e| {
                                ExportError::Other(format!("Failed to encode MOV frame: {e}"))
                            })?;
                        } else {
                            mov_encoder
                                .queue_rgba_frame(
                                    &frame.data,
                                    frame.padded_bytes_per_row as usize,
                                    timestamp,
                                )
                                .map_err(|e| {
                                    ExportError::Other(format!("Failed to encode MOV frame: {e}"))
                                })?;
                            prev_full_frame = Some(frame);
                        }
                    }
                }

                if sample_timing
                    .as_ref()
                    .is_some_and(|timing| timing.is_cancelled())
                {
                    return Err(ExportError::Other("Export cancelled".into()));
                }
                frame_count += 1;
                if let Some(timing) = &sample_timing {
                    timing.record_frame(frame_number);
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

        let render_video_task = Box::pin(cap_rendering::render_video_to_channel_with_hints(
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
        ))
        .then(|f| async { f.map_err(|v| v.to_string()) });

        let (encoder_result, render_result) = tokio::join!(encoder_thread, render_video_task);
        encoder_result?;
        render_result?;
        base.finish_video_output(mov_output_path, temporary_output)
    }
}

fn frames_rgba_equal(a: &RenderedFrame, b: &RenderedFrame) -> bool {
    if a.width != b.width || a.height != b.height {
        return false;
    }
    if Arc::ptr_eq(&a.data, &b.data) && a.padded_bytes_per_row == b.padded_bytes_per_row {
        return true;
    }
    let width = a.width as usize;
    let height = a.height as usize;
    let row_bytes = match width.checked_mul(4) {
        Some(bytes) if bytes > 0 && height > 0 => bytes,
        _ => return true,
    };
    let a_stride = a.padded_bytes_per_row as usize;
    let b_stride = b.padded_bytes_per_row as usize;
    let Some(a_need) = (height - 1)
        .checked_mul(a_stride)
        .and_then(|v| v.checked_add(row_bytes))
    else {
        return false;
    };
    let Some(b_need) = (height - 1)
        .checked_mul(b_stride)
        .and_then(|v| v.checked_add(row_bytes))
    else {
        return false;
    };
    if a.data.len() < a_need || b.data.len() < b_need {
        return false;
    }

    let probe_rows = [
        height / 2,
        height / 4,
        (height * 3) / 4,
        height / 3,
        (height * 2) / 3,
        0,
        height - 1,
    ];
    let probe_cols = [
        width / 2,
        width / 4,
        (width * 3) / 4,
        width / 8,
        (width * 7) / 8,
        0,
        width - 1,
    ];
    for &row in &probe_rows {
        let a_row = row * a_stride;
        let b_row = row * b_stride;
        for &col in &probe_cols {
            let off = col * 4;
            if a.data[a_row + off..a_row + off + 4] != b.data[b_row + off..b_row + off + 4] {
                return false;
            }
        }
    }

    if a_stride == row_bytes && b_stride == row_bytes {
        let total = row_bytes * height;
        return a.data[..total] == b.data[..total];
    }

    for row in 0..height {
        let a_start = row * a_stride;
        let b_start = row * b_stride;
        if a.data[a_start..a_start + row_bytes] != b.data[b_start..b_start + row_bytes] {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make_cursor_only_project;
    use cap_project::{
        BackgroundSource, CursorClickEvent, CursorEvents, CursorMoveEvent, CursorType,
        ProjectConfiguration,
    };
    use std::{fs, path::Path, process::Command};

    fn make_frame(width: u32, height: u32, stride: u32, data: Vec<u8>) -> RenderedFrame {
        RenderedFrame {
            data: Arc::new(data),
            width,
            height,
            padded_bytes_per_row: stride,
            frame_number: 0,
            target_time_ns: 0,
        }
    }

    #[test]
    fn frames_rgba_equal_ignores_row_padding_and_detects_single_byte_change() {
        let width = 10u32;
        let height = 8u32;
        let row_bytes = (width * 4) as usize;
        let stride_a = 64usize;
        let stride_b = 128usize;
        let mut data_a = vec![0xAAu8; stride_a * height as usize];
        let mut data_b = vec![0x55u8; stride_b * height as usize];
        for row in 0..height as usize {
            for col in 0..row_bytes {
                let value = ((row * 31 + col * 7) & 0xFF) as u8;
                data_a[row * stride_a + col] = value;
                data_b[row * stride_b + col] = value;
            }
        }

        let frame_a = make_frame(width, height, stride_a as u32, data_a);
        let frame_b = make_frame(width, height, stride_b as u32, data_b.clone());
        assert!(frames_rgba_equal(&frame_a, &frame_b));
        assert!(frames_rgba_equal(&frame_a, &frame_a));

        let mut modified = data_b;
        modified[stride_b + 5] ^= 1;
        let frame_c = make_frame(width, height, stride_b as u32, modified);
        assert!(!frames_rgba_equal(&frame_a, &frame_c));
    }

    fn run_framemd5(path: &Path) -> String {
        let output = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-pix_fmt", "yuva444p10le", "-f", "framemd5", "-"])
            .output()
            .expect("ffmpeg must be on PATH");
        assert!(
            output.status.success(),
            "ffmpeg framemd5 failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn run_ffprobe_frames(path: &Path) -> String {
        let output = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=pts,pkt_dts,duration",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .expect("ffprobe must be on PATH");
        assert!(
            output.status.success(),
            "ffprobe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn create_cursor_png(path: &Path, rgba: [u8; 4], shape_variant: u8) {
        let mut img = image::RgbaImage::new(32, 32);
        for y in 0..32u32 {
            for x in 0..32u32 {
                let inside = if shape_variant == 0 {
                    x <= y && y < 28 && x < 20
                } else {
                    let dx = x as i32 - 16;
                    let dy = y as i32 - 16;
                    dx * dx + dy * dy <= 11 * 11
                };
                if inside {
                    img.put_pixel(x, y, image::Rgba(rgba));
                } else {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                }
            }
        }
        img.save(path).unwrap();
    }

    fn create_multi_segment_project(
        dir: &Path,
        width: u32,
        height: u32,
        fps: u32,
        duration_secs: f64,
        static_repeat_video: bool,
        cursor_events: &CursorEvents,
    ) {
        let seg_dir = dir.join("content/segments/segment-0");
        let cursors_dir = dir.join("content/cursors");
        fs::create_dir_all(&seg_dir).unwrap();
        fs::create_dir_all(&cursors_dir).unwrap();

        create_cursor_png(&cursors_dir.join("arrow.png"), [255, 255, 255, 255], 0);
        create_cursor_png(&cursors_dir.join("pointer.png"), [60, 180, 255, 230], 1);

        let display_path = seg_dir.join("display.mp4");
        let source_fps = if static_repeat_video { 12 } else { fps };
        let output = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!(
                    "testsrc2=size={width}x{height}:rate={source_fps}:duration={duration_secs}"
                ),
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-threads",
                "1",
            ])
            .arg(&display_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "ffmpeg video gen failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        fs::write(
            seg_dir.join("cursor.json"),
            serde_json::to_vec(cursor_events).unwrap(),
        )
        .unwrap();

        let meta = serde_json::json!({
            "pretty_name": "MOV Bit-Exact Test",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": source_fps },
                "cursor": "content/segments/segment-0/cursor.json"
            }],
            "cursors": {
                "arrow": {
                    "imagePath": "content/cursors/arrow.png",
                    "hotspot": { "x": 0.0, "y": 0.0 }
                },
                "pointer": {
                    "imagePath": "content/cursors/pointer.png",
                    "hotspot": { "x": 0.5, "y": 0.5 }
                }
            }
        });
        fs::write(dir.join("recording-meta.json"), meta.to_string()).unwrap();
    }

    async fn export_reference_mov(
        project_path: &Path,
        config: ProjectConfiguration,
        settings: MovExportSettings,
        out_path: &Path,
    ) {
        let base = Box::pin(
            ExporterBase::builder(project_path.to_path_buf())
                .with_config(config)
                .with_output_path(out_path.to_path_buf())
                .build_video_only(),
        )
        .await
        .unwrap();

        let fps = settings.fps;
        let output_size = ProjectUniforms::get_output_size(
            &base.render_constants.options,
            &base.project_config,
            settings.resolution_base,
        );
        let video_info =
            VideoInfo::from_raw(RawVideoFormat::Rgba, output_size.0, output_size.1, fps);
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(4);

        let out_owned = out_path.to_path_buf();
        let encoder_task = tokio::task::spawn_blocking(move || {
            let mut mov = MOVFile::init(out_owned, |output| {
                ProResEncoder::builder(video_info).build(output)
            })
            .unwrap();
            let mut reusable = ffmpeg::frame::Video::new(
                ffmpeg::format::Pixel::RGBA,
                output_size.0,
                output_size.1,
            );
            while let Some((frame, _)) = rx.blocking_recv() {
                let dst_stride = reusable.stride(0);
                let src_stride = frame.padded_bytes_per_row as usize;
                let row_bytes = (frame.width * 4) as usize;
                for row in 0..frame.height as usize {
                    reusable.data_mut(0)[row * dst_stride..row * dst_stride + row_bytes]
                        .copy_from_slice(
                            &frame.data[row * src_stride..row * src_stride + row_bytes],
                        );
                }
                let ts = Duration::from_secs_f64(frame.frame_number as f64 / fps as f64);
                mov.queue_video_frame(&mut reusable, ts).unwrap();
            }
            mov.finish().unwrap();
        });

        let render_task = Box::pin(cap_rendering::render_video_to_channel(
            &base.render_constants,
            &base.project_config,
            tx,
            &base.recording_meta,
            &base.studio_meta,
            base.segments
                .iter()
                .map(|s| RenderSegment {
                    cursor: s.cursor.clone(),
                    hover_changes: s.hover_changes.clone(),
                    keyboard: s.keyboard.clone(),
                    decoders: s.decoders.clone(),
                    render_display: !settings.cursor_only,
                })
                .collect(),
            fps,
            settings.resolution_base,
            &base.recordings,
            None,
            false,
        ));

        let (enc_res, ren_res) = tokio::join!(encoder_task, render_task);
        enc_res.unwrap();
        ren_res.unwrap();
    }

    async fn export_optimized_mov(
        project_path: &Path,
        config: ProjectConfiguration,
        settings: MovExportSettings,
        out_path: &Path,
    ) {
        let base = Box::pin(
            ExporterBase::builder(project_path.to_path_buf())
                .with_config(config)
                .with_output_path(out_path.to_path_buf())
                .build_video_only(),
        )
        .await
        .unwrap();
        Box::pin(settings.export(base, |_| true)).await.unwrap();
    }

    fn complex_cursor_events() -> CursorEvents {
        let mut moves = Vec::new();
        moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "arrow".into(),
            time_ms: 0.0,
            x: -1.0,
            y: -1.0,
        });
        moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "arrow".into(),
            time_ms: 350.0,
            x: 0.35,
            y: 0.40,
        });
        moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "arrow".into(),
            time_ms: 850.0,
            x: 0.35,
            y: 0.40,
        });
        for step in 0..=12 {
            let t = 900.0 + step as f64 * 50.0;
            let frac = step as f64 / 12.0;
            let x = -0.05 + frac * 1.12;
            let y = 0.02 + (frac * std::f64::consts::PI * 2.0).sin().abs() * 0.96;
            moves.push(CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: if step >= 6 {
                    "pointer".into()
                } else {
                    "arrow".into()
                },
                time_ms: t,
                x,
                y,
            });
        }
        moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "pointer".into(),
            time_ms: 1550.0,
            x: 0.5,
            y: 0.5,
        });
        moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "pointer".into(),
            time_ms: 2550.0,
            x: 2.5,
            y: 2.5,
        });

        let clicks = vec![
            CursorClickEvent {
                active_modifiers: vec![],
                cursor_num: 0,
                cursor_id: "arrow".into(),
                time_ms: 1000.0,
                down: true,
            },
            CursorClickEvent {
                active_modifiers: vec![],
                cursor_num: 0,
                cursor_id: "arrow".into(),
                time_ms: 1080.0,
                down: false,
            },
            CursorClickEvent {
                active_modifiers: vec![],
                cursor_num: 0,
                cursor_id: "pointer".into(),
                time_ms: 1250.0,
                down: true,
            },
            CursorClickEvent {
                active_modifiers: vec![],
                cursor_num: 0,
                cursor_id: "pointer".into(),
                time_ms: 1320.0,
                down: false,
            },
        ];

        CursorEvents { moves, clicks }
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg, ffprobe, and a wgpu adapter"]
    async fn cursor_only_complex_matches_full_pipeline_bit_exact() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("project.cap");
        let width = 320u32;
        let height = 240u32;
        let fps = 60u32;
        create_multi_segment_project(
            &project_dir,
            width,
            height,
            fps,
            2.85,
            false,
            &complex_cursor_events(),
        );

        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "background": {
                "source": { "type": "color", "value": [30, 30, 46] },
                "padding": 12.0
            },
            "cursor": {
                "raw": true,
                "useSvg": false,
                "hideWhenIdle": true,
                "hideWhenIdleDelay": 0.5,
                "motionBlur": 0.8,
                "rotationAmount": 1.0,
                "baseRotation": 0.25,
                "ripple": { "enabled": true }
            },
            "screenMotionBlur": 0.5,
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 2.85 }],
                "zoomSegments": [{
                    "start": 1.0,
                    "end": 1.6,
                    "amount": 2.0,
                    "mode": { "manual": { "x": 0.5, "y": 0.5 } }
                }]
            }
        }))
        .unwrap();
        let config = make_cursor_only_project(config);

        let settings = MovExportSettings {
            fps,
            resolution_base: XY::new(width, height),
            cursor_only: true,
        };

        let hint_base = Box::pin(
            ExporterBase::builder(project_dir.clone())
                .with_config(config.clone())
                .build_video_only(),
        )
        .await
        .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(RenderedVideoFrame, u32)>(8);
        let collector = tokio::spawn(async move {
            let mut empty = 0u32;
            let mut repeat = 0u32;
            let mut dirty = 0u32;
            let mut full = 0u32;
            while let Some((vf, _)) = rx.recv().await {
                match vf {
                    RenderedVideoFrame::EmptyTransparent { .. } => empty += 1,
                    RenderedVideoFrame::RepeatPrevious { .. } => repeat += 1,
                    RenderedVideoFrame::DirtyRect { .. } => dirty += 1,
                    RenderedVideoFrame::Full(_) => full += 1,
                }
            }
            (empty, repeat, dirty, full)
        });
        cap_rendering::render_video_to_channel_with_hints(
            &hint_base.render_constants,
            &hint_base.project_config,
            tx,
            &hint_base.recording_meta,
            &hint_base.studio_meta,
            hint_base
                .segments
                .iter()
                .map(|s| RenderSegment {
                    cursor: s.cursor.clone(),
                    hover_changes: s.hover_changes.clone(),
                    keyboard: s.keyboard.clone(),
                    decoders: s.decoders.clone(),
                    render_display: false,
                })
                .collect(),
            fps,
            settings.resolution_base,
            &hint_base.recordings,
            None,
            false,
        )
        .await
        .unwrap();
        let (empty_count, repeat_count, dirty_count, full_count) = collector.await.unwrap();
        assert!(empty_count > 10, "expected empty frames, got {empty_count}");
        assert!(
            repeat_count > 10,
            "expected static cursor repeat frames, got {repeat_count}"
        );
        assert!(
            dirty_count > 20,
            "expected moving dirty-rect frames, got {dirty_count}"
        );
        assert_eq!(full_count, 0, "expected pure cursor-only frames");

        let ref_mov = dir.path().join("ref_cursor_only.mov");
        let opt_mov = dir.path().join("opt_cursor_only.mov");
        Box::pin(export_reference_mov(
            &project_dir,
            config.clone(),
            settings,
            &ref_mov,
        ))
        .await;
        Box::pin(export_optimized_mov(
            &project_dir,
            config,
            settings,
            &opt_mov,
        ))
        .await;

        assert_eq!(
            run_framemd5(&ref_mov),
            run_framemd5(&opt_mov),
            "cursor_only framemd5 differed from full pipeline"
        );
        assert_eq!(
            run_ffprobe_frames(&ref_mov),
            run_ffprobe_frames(&opt_mov),
            "cursor_only ffprobe frame timestamps/durations differed"
        );
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg, ffprobe, and a wgpu adapter"]
    async fn cursor_only_circle_all_empty_and_opaque_bg_match_full_pipeline_bit_exact() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("project.cap");
        let width = 320u32;
        let height = 240u32;
        let fps = 60u32;
        create_multi_segment_project(
            &project_dir,
            width,
            height,
            fps,
            1.5,
            false,
            &complex_cursor_events(),
        );

        let settings = MovExportSettings {
            fps,
            resolution_base: XY::new(width, height),
            cursor_only: true,
        };

        let mut circle_config = ProjectConfiguration::default();
        circle_config.cursor.set_cursor_type(CursorType::Circle);
        circle_config.cursor.ripple.enabled = true;
        circle_config.cursor.raw = false;
        let circle_config = make_cursor_only_project(circle_config);

        let ref_circle = dir.path().join("ref_circle.mov");
        let opt_circle = dir.path().join("opt_circle.mov");
        Box::pin(export_reference_mov(
            &project_dir,
            circle_config.clone(),
            settings,
            &ref_circle,
        ))
        .await;
        Box::pin(export_optimized_mov(
            &project_dir,
            circle_config,
            settings,
            &opt_circle,
        ))
        .await;
        assert_eq!(run_framemd5(&ref_circle), run_framemd5(&opt_circle));
        assert_eq!(
            run_ffprobe_frames(&ref_circle),
            run_ffprobe_frames(&opt_circle)
        );

        let mut empty_config = ProjectConfiguration::default();
        empty_config.cursor.hide = true;
        let empty_config = make_cursor_only_project(empty_config);

        let ref_empty = dir.path().join("ref_empty.mov");
        let opt_empty = dir.path().join("opt_empty.mov");
        Box::pin(export_reference_mov(
            &project_dir,
            empty_config.clone(),
            settings,
            &ref_empty,
        ))
        .await;
        Box::pin(export_optimized_mov(
            &project_dir,
            empty_config,
            settings,
            &opt_empty,
        ))
        .await;
        assert_eq!(run_framemd5(&ref_empty), run_framemd5(&opt_empty));
        assert_eq!(
            run_ffprobe_frames(&ref_empty),
            run_ffprobe_frames(&opt_empty)
        );

        let mut opaque_bg_config = ProjectConfiguration::default();
        opaque_bg_config.cursor.hide = true;
        opaque_bg_config.background.source = BackgroundSource::Color {
            value: [30, 60, 120],
            alpha: 255,
        };
        let ref_bg = dir.path().join("ref_opaque_bg.mov");
        let opt_bg = dir.path().join("opt_opaque_bg.mov");
        Box::pin(export_reference_mov(
            &project_dir,
            opaque_bg_config.clone(),
            settings,
            &ref_bg,
        ))
        .await;
        Box::pin(export_optimized_mov(
            &project_dir,
            opaque_bg_config,
            settings,
            &opt_bg,
        ))
        .await;
        assert_eq!(run_framemd5(&ref_bg), run_framemd5(&opt_bg));
        assert_eq!(run_ffprobe_frames(&ref_bg), run_ffprobe_frames(&opt_bg));
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg, ffprobe, and a wgpu adapter"]
    async fn full_scene_mov_with_repeated_frames_matches_full_pipeline_bit_exact() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("project_full.cap");
        let width = 320u32;
        let height = 240u32;
        let fps = 60u32;
        create_multi_segment_project(
            &project_dir,
            width,
            height,
            fps,
            1.55,
            true,
            &CursorEvents::default(),
        );

        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Color {
            value: [30, 30, 46],
            alpha: 255,
        };
        config.background.padding = 10.0;

        let settings = MovExportSettings {
            fps,
            resolution_base: XY::new(width, height),
            cursor_only: false,
        };

        let ref_mov = dir.path().join("ref_full.mov");
        let opt_mov = dir.path().join("opt_full.mov");
        Box::pin(export_reference_mov(
            &project_dir,
            config.clone(),
            settings,
            &ref_mov,
        ))
        .await;
        Box::pin(export_optimized_mov(
            &project_dir,
            config,
            settings,
            &opt_mov,
        ))
        .await;

        let ref_md5 = run_framemd5(&ref_mov);
        let opt_md5 = run_framemd5(&opt_mov);
        assert_eq!(
            ref_md5, opt_md5,
            "full-scene MOV framemd5 differed from full pipeline"
        );
        let frame_hashes: Vec<&str> = opt_md5
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
            .filter_map(|line| line.split(',').next_back().map(str::trim))
            .collect();
        let consecutive_repeats = frame_hashes
            .windows(2)
            .filter(|pair| pair[0] == pair[1])
            .count();
        assert!(
            consecutive_repeats >= 60,
            "expected >=60 consecutive repeated frames, got {consecutive_repeats} out of {}",
            frame_hashes.len()
        );
        assert_eq!(
            run_ffprobe_frames(&ref_mov),
            run_ffprobe_frames(&opt_mov),
            "full-scene MOV ffprobe timestamps/durations differed"
        );
    }
}
