use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError, mpsc},
};

use cap_camera_effects::{MaskPreparer, SegmentedPicture};
use cap_project::{ProjectConfiguration, TimelineSegment};

use crate::{
    DecodedFrame, FrameFetch, FrameWindows, OfflineFetch, RenderSegment,
    decoder::{AsyncVideoDecoderHandle, DecodedFrameStorageIdentity, DecoderType},
    segment_timing::segment_frame_times,
};

const FRAMES_AHEAD: usize = 6;
const WORKERS: usize = 3;
const MODEL_SIZE: usize = 256;

struct CameraRequest {
    decoder: AsyncVideoDecoderHandle,
    time: f32,
    track_offset: f32,
    clip_end: f64,
}

pub(crate) struct CameraAhead {
    masks: Arc<CameraMasks>,
    requests: tokio::sync::mpsc::UnboundedSender<CameraRequest>,
    reader: tokio::task::JoinHandle<()>,
    last_requested: Option<u32>,
}

impl CameraAhead {
    /// Linux only: each worker would open its own DirectML session on Windows,
    /// and macOS segments with Vision.
    pub(crate) fn start(
        project: &ProjectConfiguration,
        segments: &[RenderSegment],
    ) -> Option<Self> {
        let cameras = segments
            .iter()
            .filter(|segment| segment.render_display)
            .filter_map(|segment| segment.decoders.camera.as_ref())
            .map(|camera| camera.decoder_type());
        if !cfg!(target_os = "linux") || !worth_reading_ahead(project, cameras) {
            return None;
        }
        let masks = Arc::new(
            CameraMasks::new()
                .inspect_err(
                    |error| tracing::warn!(%error, "Camera masks will not be prepared ahead"),
                )
                .ok()?,
        );
        let (requests, reader) = spawn(masks.clone());
        Some(Self {
            requests,
            reader,
            masks,
            last_requested: None,
        })
    }

    pub(crate) fn masks(&self) -> Arc<CameraMasks> {
        self.masks.clone()
    }

    pub(crate) async fn stop(self) {
        self.reader.abort();
        let masks = self.masks;
        let _ = tokio::task::spawn_blocking(move || masks.preparer.stop()).await;
    }

    pub(crate) fn read_from(
        &mut self,
        next_frame: Option<u32>,
        windows: &FrameWindows,
        project: &ProjectConfiguration,
        segments: &[RenderSegment],
        fps: u32,
    ) {
        let read_ahead_secs = |clip: &TimelineSegment| {
            segments
                .get(clip.recording_clip as usize)
                .and_then(|segment| segment.decoders.camera.as_ref())
                .map_or(0.0, |camera| camera.clip_read_ahead_secs())
        };
        for (frame, time, clip) in frames_ahead(next_frame, windows, project, fps, read_ahead_secs)
        {
            if self.last_requested.is_some_and(|last| frame <= last) {
                continue;
            }
            self.last_requested = Some(frame);
            let Some(segment) = segments
                .get(clip.recording_clip as usize)
                .filter(|segment| segment.render_display)
            else {
                continue;
            };
            let offsets = project
                .clips
                .iter()
                .find(|config| config.index == clip.recording_clip)
                .map(|config| config.offsets)
                .unwrap_or_default();
            let (camera_time, _) =
                segment_frame_times(time as f32, segment.decoders.segment_offset, offsets);
            let Some(decoder) = segment
                .decoders
                .camera
                .as_ref()
                .filter(|decoder| decoder.get_time(camera_time) >= 0.0)
            else {
                continue;
            };
            let _ = self.requests.send(CameraRequest {
                decoder: decoder.clone(),
                time: camera_time,
                track_offset: offsets.camera,
                clip_end: clip.end,
            });
        }
    }
}

/// Hardware decoders can leave the picture on the GPU, where the workers cannot
/// read it.
fn worth_reading_ahead(
    project: &ProjectConfiguration,
    cameras: impl Iterator<Item = DecoderType>,
) -> bool {
    let mut cameras = cameras.peekable();
    project.requires_camera()
        && project.camera.background_blur.is_active()
        && cameras.peek().is_some()
        && cameras.all(|decoder| decoder == DecoderType::FFmpegSoftware)
}

/// Stops at a cut, and before the decoder would drop `next_frame`: the renderer
/// asks for that one too, and the decoder would seek back and forth.
fn frames_ahead<'a>(
    next_frame: Option<u32>,
    windows: &'a FrameWindows,
    project: &'a ProjectConfiguration,
    fps: u32,
    read_ahead_secs: impl Fn(&TimelineSegment) -> f64 + 'a,
) -> impl Iterator<Item = (u32, f64, &'a TimelineSegment)> {
    let mut first = None;
    std::iter::successors(next_frame, |&frame| {
        windows.next_after(frame).filter(|&next| next == frame + 1)
    })
    .take(FRAMES_AHEAD)
    .map_while(move |frame| {
        let (time, clip) = project.get_segment_time(f64::from(frame) / f64::from(fps))?;
        let (first_time, first_clip) = *first.get_or_insert((time, clip));
        (std::ptr::eq(first_clip, clip) && (time - first_time).abs() <= read_ahead_secs(clip))
            .then_some((frame, time, clip))
    })
}

enum Mask {
    Pending(mpsc::Receiver<SegmentedPicture>),
    Ready(Arc<SegmentedPicture>),
    Failed,
}

pub(crate) struct CameraMasks {
    preparer: MaskPreparer,
    masks: Mutex<VecDeque<(DecodedFrameStorageIdentity, Arc<Mutex<Mask>>)>>,
}

impl CameraMasks {
    fn new() -> anyhow::Result<Self> {
        Ok(Self {
            preparer: MaskPreparer::new(WORKERS)?,
            masks: Mutex::default(),
        })
    }

    fn prepare(&self, frame: DecodedFrame) {
        if CpuPicture::new(&frame).is_none() {
            return;
        }
        let identity = frame.storage_identity();
        let mut masks = self.masks.lock().unwrap_or_else(PoisonError::into_inner);
        if masks.iter().any(|(other, _)| other.matches(&identity)) {
            return;
        }
        let mask = self.preparer.prepare(move |rgba| {
            if let Some(picture) = CpuPicture::new(&frame) {
                picture.shrink(rgba);
            }
        });
        masks.push_back((identity, Arc::new(Mutex::new(Mask::Pending(mask)))));
        if masks.len() > FRAMES_AHEAD + 2 {
            masks.pop_front();
        }
    }

    pub(crate) fn get(
        &self,
        picture: &DecodedFrameStorageIdentity,
    ) -> Option<Arc<SegmentedPicture>> {
        let mask = {
            let mut masks = self.masks.lock().unwrap_or_else(PoisonError::into_inner);
            let index = masks.iter().position(|(other, _)| other.matches(picture))?;
            masks.drain(..index);
            masks.front()?.1.clone()
        };
        let mut mask = mask.lock().unwrap_or_else(PoisonError::into_inner);
        if let Mask::Pending(pending) = &*mask {
            *mask = pending
                .recv()
                .map_or(Mask::Failed, |mask| Mask::Ready(Arc::new(mask)));
        }
        match &*mask {
            Mask::Ready(mask) => Some(mask.clone()),
            _ => None,
        }
    }
}

fn spawn(
    masks: Arc<CameraMasks>,
) -> (
    tokio::sync::mpsc::UnboundedSender<CameraRequest>,
    tokio::task::JoinHandle<()>,
) {
    let (requests, mut queue) = tokio::sync::mpsc::unbounded_channel::<CameraRequest>();
    let reader = tokio::spawn(async move {
        while let Some(request) = queue.recv().await {
            let fetch = FrameFetch::Offline(OfflineFetch::Export {
                initial: false,
                end: request.clip_end,
            });
            if let Ok(Some(frame)) = fetch
                .frame(&request.decoder, request.time, request.track_offset)
                .await
            {
                masks.prepare(frame);
            }
        }
    });
    (requests, reader)
}

struct CpuPicture<'a> {
    luma: &'a [u8],
    luma_stride: usize,
    u: &'a [u8],
    v: &'a [u8],
    chroma_stride: usize,
    chroma_step: usize,
    width: usize,
    height: usize,
    gains: [f32; 4],
}

impl<'a> CpuPicture<'a> {
    fn new(frame: &'a DecodedFrame) -> Option<Self> {
        let luma = frame.y_plane()?;
        let (u, v, chroma_step) = match frame.uv_plane() {
            Some(uv) => (uv, uv.get(1..)?, 2),
            None => (frame.u_plane()?, frame.v_plane()?, 1),
        };
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        let (luma_stride, chroma_stride) = (frame.y_stride() as usize, frame.uv_stride() as usize);
        let chroma_end = (height.div_ceil(2).checked_sub(1)?) * chroma_stride
            + (width.div_ceil(2).checked_sub(1)?) * chroma_step;
        if luma.len() < (height - 1) * luma_stride + width
            || u.len() <= chroma_end
            || v.len() <= chroma_end
        {
            return None;
        }
        Some(Self {
            luma,
            luma_stride,
            u,
            v,
            chroma_stride,
            chroma_step,
            width,
            height,
            gains: frame
                .matrix()
                .shader_constants()
                .map(|(_, gain)| gain as f32),
        })
    }

    /// The conversion in nv12_to_rgba.wgsl and yuv420p_to_rgba.wgsl.
    fn rgb(&self, x: usize, y: usize) -> [f32; 3] {
        let chroma = y / 2 * self.chroma_stride + x / 2 * self.chroma_step;
        let luma = (f32::from(self.luma[y * self.luma_stride + x]) - 16.0) * (255.0 / 219.0);
        let u = f32::from(self.u[chroma]) - 128.0;
        let v = f32::from(self.v[chroma]) - 128.0;
        let [rv, gu, gv, bu] = self.gains;
        [luma + rv * v, luma - gu * u - gv * v, luma + bu * u]
            .map(|value| (value.clamp(0.0, 255.0) + 0.5).floor())
    }

    /// What the blur's GPU downsample gives the model: one bilinear sample at
    /// the centre of each model pixel.
    fn shrink(&self, rgba: &mut Vec<u8>) {
        let columns = samples(self.width);
        rgba.clear();
        rgba.reserve(MODEL_SIZE * MODEL_SIZE * 4);
        for (y0, y1, fy) in samples(self.height) {
            for &(x0, x1, fx) in &columns {
                let corners = [
                    self.rgb(x0, y0),
                    self.rgb(x1, y0),
                    self.rgb(x0, y1),
                    self.rgb(x1, y1),
                ];
                let pixel: [u8; 3] = std::array::from_fn(|channel| {
                    let [a, b, c, d] = corners.map(|corner| corner[channel]);
                    let top = a + (b - a) * fx;
                    let bottom = c + (d - c) * fx;
                    (top + (bottom - top) * fy + 0.5) as u8
                });
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
    }
}

fn samples(length: usize) -> [(usize, usize, f32); MODEL_SIZE] {
    std::array::from_fn(|index| {
        let position = ((index as f32 + 0.5) * length as f32 / MODEL_SIZE as f32 - 0.5)
            .clamp(0.0, (length - 1) as f32);
        let first = position as usize;
        (first, (first + 1).min(length - 1), position.fract())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 640;
    const HEIGHT: usize = 360;
    const STRIDE: usize = 704;

    fn luma(x: usize, y: usize) -> u8 {
        (16 + (x * 3 + y * 5) % 220) as u8
    }

    fn chroma(x: usize, y: usize) -> [u8; 2] {
        [(64 + (x + y) % 128) as u8, (200 - (x * 2 + y) % 128) as u8]
    }

    fn padded_luma() -> Vec<u8> {
        (0..HEIGHT)
            .flat_map(|y| (0..STRIDE).map(move |x| if x < WIDTH { luma(x, y) } else { 0 }))
            .collect()
    }

    fn nv12() -> DecodedFrame {
        let mut data = padded_luma();
        for y in 0..HEIGHT / 2 {
            data.extend((0..STRIDE / 2).flat_map(|x| chroma(x, y)));
        }
        DecodedFrame::new_nv12(
            data,
            WIDTH as u32,
            HEIGHT as u32,
            STRIDE as u32,
            STRIDE as u32,
        )
    }

    fn yuv420p() -> DecodedFrame {
        let mut data = padded_luma();
        for plane in 0..2 {
            for y in 0..HEIGHT / 2 {
                data.extend((0..STRIDE / 2).map(|x| chroma(x, y)[plane]));
            }
        }
        DecodedFrame::new_yuv420p(
            data,
            WIDTH as u32,
            HEIGHT as u32,
            STRIDE as u32,
            STRIDE as u32 / 2,
        )
    }

    fn shrunk(frame: &DecodedFrame) -> Vec<u8> {
        let mut rgba = Vec::new();
        CpuPicture::new(frame).unwrap().shrink(&mut rgba);
        rgba
    }

    #[test]
    fn model_pixels_sample_the_converted_picture_at_their_centres() {
        let rgba = shrunk(&nv12());
        assert_eq!(rgba.len(), MODEL_SIZE * MODEL_SIZE * 4);
        for (column, row) in [(0, 0), (17, 200), (128, 128), (255, 255)] {
            let sample = |position: f64, length: usize| {
                let position = position.clamp(0.0, (length - 1) as f64);
                let first = position.floor();
                (
                    first as usize,
                    (first as usize + 1).min(length - 1),
                    position - first,
                )
            };
            let (x0, x1, fx) = sample((column as f64 + 0.5) * 2.5 - 0.5, WIDTH);
            let (y0, y1, fy) = sample((row as f64 + 0.5) * 1.40625 - 0.5, HEIGHT);
            let rgb = |x: usize, y: usize| {
                let [u, v] = chroma(x / 2, y / 2).map(|value| f64::from(value) - 128.0);
                let luma = (f64::from(luma(x, y)) - 16.0) * 255.0 / 219.0;
                [
                    luma + 1.596027 * v,
                    luma - 0.391762 * u - 0.812968 * v,
                    luma + 2.017232 * u,
                ]
                .map(|value| value.clamp(0.0, 255.0))
            };
            for channel in 0..3 {
                let expected = (rgb(x0, y0)[channel] * (1.0 - fx) + rgb(x1, y0)[channel] * fx)
                    * (1.0 - fy)
                    + (rgb(x0, y1)[channel] * (1.0 - fx) + rgb(x1, y1)[channel] * fx) * fy;
                let actual = rgba[(row * MODEL_SIZE + column) * 4 + channel];
                assert!(
                    (f64::from(actual) - expected).abs() <= 1.1,
                    "channel {channel} at {column},{row}: {actual}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn planar_and_interleaved_chroma_give_the_model_the_same_pixels() {
        assert!(shrunk(&nv12()) == shrunk(&yuv420p()));
    }

    #[test]
    fn pictures_without_whole_planes_in_memory_are_left_to_the_renderer() {
        let cut = DecodedFrame::new_nv12(
            vec![0; STRIDE * HEIGHT],
            WIDTH as u32,
            HEIGHT as u32,
            STRIDE as u32,
            STRIDE as u32,
        );
        assert!(CpuPicture::new(&cut).is_none());
        let rgba = DecodedFrame::new(vec![0; WIDTH * HEIGHT * 4], WIDTH as u32, HEIGHT as u32);
        assert!(CpuPicture::new(&rgba).is_none());
    }

    #[test]
    fn only_a_visible_blurred_camera_decoded_in_software_is_read_ahead() {
        use DecoderType::{FFmpegHardware, FFmpegSoftware};
        let mut project = ProjectConfiguration::default();
        project.camera.background_blur.mode = cap_project::BackgroundBlurMode::Heavy;
        let worth = |project: &_, cameras: &[DecoderType]| {
            worth_reading_ahead(project, cameras.iter().copied())
        };

        assert!(worth(&project, &[FFmpegSoftware, FFmpegSoftware]));
        assert!(!worth(&project, &[]));
        assert!(!worth(&project, &[FFmpegSoftware, FFmpegHardware]));

        let mut hidden = project.clone();
        hidden.camera.hide = true;
        assert!(!worth(&hidden, &[FFmpegSoftware]));

        project.camera.background_blur.mode = cap_project::BackgroundBlurMode::Off;
        assert!(!worth(&project, &[FFmpegSoftware]));
    }

    #[test]
    fn reading_ahead_stops_at_cuts_and_gaps() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 1.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 9.0, "end": 10.0 },
                ],
                "zoomSegments": [],
            },
        }))
        .unwrap();
        let ahead = |next, windows: &FrameWindows| {
            frames_ahead(next, windows, &project, 30, |_| 1.0)
                .map(|(frame, ..)| frame)
                .collect::<Vec<_>>()
        };

        let all = FrameWindows::all(60);
        assert_eq!(ahead(Some(3), &all), [3, 4, 5, 6, 7, 8]);
        assert_eq!(ahead(Some(28), &all), [28, 29]);
        assert_eq!(ahead(Some(30), &all), [30, 31, 32, 33, 34, 35]);
        assert_eq!(ahead(Some(58), &all), [58, 59]);
        assert!(ahead(None, &all).is_empty());
        let sampled = FrameWindows::new(vec![0..3, 20..25]);
        assert_eq!(ahead(Some(1), &sampled), [1, 2]);
    }

    #[test]
    fn reading_ahead_stays_within_what_the_decoder_keeps() {
        let ahead = |timescale: f64, read_ahead_secs: f64| {
            let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
                "timeline": {
                    "segments": [{
                        "recordingSegment": 0,
                        "timescale": timescale,
                        "start": 0.0,
                        "end": 60.0,
                    }],
                    "zoomSegments": [],
                },
            }))
            .unwrap();
            frames_ahead(Some(10), &FrameWindows::all(60), &project, 30, |_| {
                read_ahead_secs
            })
            .count()
        };

        assert_eq!(ahead(1.0, 0.5), FRAMES_AHEAD);
        assert_eq!(ahead(8.0, 0.5), 2);
        assert_eq!(ahead(1.0, 0.05), 2);
        assert_eq!(ahead(1.0, 0.0), 1);
    }

    fn masks(entries: Vec<(&DecodedFrame, Mask)>) -> CameraMasks {
        CameraMasks {
            preparer: MaskPreparer::new(0).unwrap(),
            masks: Mutex::new(
                entries
                    .into_iter()
                    .map(|(frame, mask)| (frame.storage_identity(), Arc::new(Mutex::new(mask))))
                    .collect(),
            ),
        }
    }

    #[test]
    fn a_picture_only_gets_the_mask_made_from_it() {
        let (first, second, unknown) = (nv12(), nv12(), nv12());
        let (first_mask, second_mask) = (
            Arc::new(SegmentedPicture::default()),
            Arc::new(SegmentedPicture::default()),
        );
        let masks = masks(vec![
            (&first, Mask::Ready(first_mask.clone())),
            (&second, Mask::Ready(second_mask.clone())),
        ]);
        let get = |frame: &DecodedFrame| masks.get(&frame.storage_identity());

        assert!(get(&unknown).is_none());
        assert!(Arc::ptr_eq(&get(&first).unwrap(), &first_mask));
        // A 60 fps export shows each picture of a 30 fps camera twice.
        assert!(Arc::ptr_eq(&get(&first).unwrap(), &first_mask));
        assert!(Arc::ptr_eq(&get(&second).unwrap(), &second_mask));
        assert!(get(&first).is_none());
    }

    #[test]
    fn a_mask_that_could_not_be_made_is_left_to_the_renderer() {
        let frame = nv12();
        let masks = masks(Vec::new());
        masks.prepare(frame.clone());
        assert!(masks.get(&frame.storage_identity()).is_none());
        assert!(masks.get(&frame.storage_identity()).is_none());
    }
}
