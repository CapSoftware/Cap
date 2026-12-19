use cap_project::XY;
use cap_rendering::{FrameWindows, RenderSegment, RenderedFrame};
use image::RgbaImage;

use crate::{ExportError, ExporterBase};

pub fn frame_at(time: f64, fps: u32, total_frames: u32) -> u32 {
    if total_frames == 0 || fps == 0 || !time.is_finite() {
        return 0;
    }
    // A playhead parked on a frame boundary must land on that frame, not
    // the one before it, when `time * fps` comes out a hair under.
    let frame = (time.max(0.0) * fps as f64 + 1e-6).floor();
    if frame >= total_frames as f64 {
        total_frames - 1
    } else {
        frame as u32
    }
}

impl ExporterBase {
    pub async fn render_still(
        self,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
    ) -> Result<RgbaImage, ExportError> {
        if fps == 0 {
            return Err(ExportError::Other(
                "Export frame rate must be at least 1 fps".to_string(),
            ));
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(4);
        let render = cap_rendering::render_video_to_channel(
            &self.render_constants,
            &self.project_config,
            tx,
            &self.recording_meta,
            &self.studio_meta,
            self.segments
                .iter()
                .map(|segment| RenderSegment {
                    cursor: segment.cursor.clone(),
                    hover_changes: segment.hover_changes.clone(),
                    keyboard: segment.keyboard.clone(),
                    decoders: segment.decoders.clone(),
                    render_display: true,
                })
                .collect(),
            fps,
            resolution_base,
            &self.recordings,
            Some(FrameWindows::new(
                std::iter::once(
                    frame_number - crate::mp4::turbo::preroll_frames(fps, frame_number)
                        ..frame_number + 1,
                )
                .collect(),
            )),
            true,
        );
        let receive = async {
            let mut still = None;
            // The loop keeps one frame in flight, so the number sent beside a
            // frame is the one just submitted, not the frame's own.
            while let Some((frame, _)) = rx.recv().await {
                if frame.frame_number == frame_number {
                    still = Some(frame);
                }
            }
            still
        };
        let (rendered, still) = tokio::join!(render, receive);
        rendered?;
        let frame = still.ok_or_else(|| ExportError::Other("No frame at that time".to_string()))?;
        into_rgba_image(frame)
    }
}

fn into_rgba_image(mut frame: RenderedFrame) -> Result<RgbaImage, ExportError> {
    let (width, height) = (frame.width, frame.height);
    if width != 0
        && height != 0
        && width.checked_mul(4) == Some(frame.padded_bytes_per_row)
        && let Some(len) = (frame.padded_bytes_per_row as usize).checked_mul(height as usize)
        && frame.data.len() == len
        && let Some(pixels) = std::sync::Arc::get_mut(&mut frame.data)
    {
        return RgbaImage::from_raw(width, height, std::mem::take(pixels))
            .ok_or_else(|| ExportError::Other("The rendered frame has the wrong size".into()));
    }
    rgba_image(&frame)
}

pub fn rgba_image(frame: &RenderedFrame) -> Result<RgbaImage, ExportError> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let stride = frame.padded_bytes_per_row as usize;
    let row_bytes = width.saturating_mul(4);
    let required = stride
        .checked_mul(height.saturating_sub(1))
        .and_then(|offset| offset.checked_add(row_bytes));
    if width == 0
        || height == 0
        || stride < row_bytes
        || required.is_none_or(|required| frame.data.len() < required)
    {
        return Err(ExportError::Other(
            "The rendered frame does not match its layout".to_string(),
        ));
    }
    let mut pixels = Vec::with_capacity(row_bytes * height);
    for row in frame.data.chunks(stride).take(height) {
        pixels.extend_from_slice(&row[..row_bytes]);
    }
    RgbaImage::from_raw(frame.width, frame.height, pixels)
        .ok_or_else(|| ExportError::Other("The rendered frame has the wrong size".to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_playhead_time_maps_to_the_export_frame_it_shows() {
        assert_eq!(frame_at(0.0, 30, 90), 0);
        assert_eq!(frame_at(1.0, 30, 90), 30);
        // 0.1 * 30 is 2.9999999999999996 in floating point.
        assert_eq!(frame_at(0.1, 30, 90), 3);
        assert_eq!(frame_at(1.0 / 60.0 - 0.001, 60, 90), 0);
        assert_eq!(frame_at(-2.0, 30, 90), 0);
        assert_eq!(frame_at(f64::NAN, 30, 90), 0);
        // The end of the timeline is past the last frame.
        assert_eq!(frame_at(3.0, 30, 90), 89);
        assert_eq!(frame_at(100.0, 30, 90), 89);
        assert_eq!(frame_at(1.0, 30, 0), 0);
        assert_eq!(frame_at(1.0, 0, 90), 0);
    }

    fn frame(width: u32, height: u32, stride: u32, data: Vec<u8>) -> RenderedFrame {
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
    fn row_padding_is_dropped_and_pixels_are_kept_exactly() {
        // 2 x 2 RGBA, rows padded from 8 to 12 bytes.
        let data = vec![
            1, 2, 3, 4, 5, 6, 7, 8, 99, 99, 99, 99, //
            9, 10, 11, 12, 13, 14, 15, 16, 99, 99, 99, 99,
        ];
        let image = rgba_image(&frame(2, 2, 12, data)).unwrap();
        assert_eq!(
            image.as_raw(),
            &vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
        // The last row may end without its padding.
        let short = vec![1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8];
        let image = rgba_image(&frame(1, 2, 8, short)).unwrap();
        assert_eq!(image.as_raw(), &vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn an_owned_packed_still_reuses_its_readback() {
        let input = frame(2, 2, 8, (0..16).collect());
        let ptr = input.data.as_ptr();
        let image = into_rgba_image(input).unwrap();
        assert_eq!(image.as_raw().as_ptr(), ptr);
        assert_eq!(image.as_raw(), &(0..16).collect::<Vec<_>>());
    }

    #[test]
    fn shared_or_padded_stills_keep_exact_pixels() {
        let shared = frame(2, 2, 8, (0..16).collect());
        let owner = Arc::clone(&shared.data);
        let image = into_rgba_image(shared).unwrap();
        assert_eq!(image.as_raw(), owner.as_ref());
        let padded = frame(1, 2, 8, (0..12).collect());
        assert_eq!(
            into_rgba_image(padded).unwrap().as_raw(),
            &[0, 1, 2, 3, 8, 9, 10, 11]
        );
    }

    #[test]
    fn a_frame_shorter_than_its_layout_is_refused() {
        assert!(rgba_image(&frame(2, 2, 8, vec![0; 12])).is_err());
        assert!(rgba_image(&frame(2, 2, 4, vec![0; 16])).is_err());
        assert!(rgba_image(&frame(0, 2, 8, vec![0; 16])).is_err());
    }
}
