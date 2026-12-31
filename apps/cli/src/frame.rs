use std::path::{Path, PathBuf};

use cap_export::ExporterBase;
use cap_project::{
    ClipTransitionType, InstantRecordingMeta, ProjectConfiguration, RecordingMeta,
    RecordingMetaInner, SingleSegment, StudioRecordingMeta, StudioRecordingStatus,
    TimelineFrameMapping, VideoMeta,
};
use cap_rendering::RenderedFrame;
use clap::{ArgGroup, Args};
use image::{ImageEncoder, codecs::png::PngEncoder};
use serde::Serialize;

use crate::{
    OutputFormat,
    export::{instant_input_metadata, parse_resolution, studio_render_config},
    finish_json, resolve_format, write_json,
};

#[derive(Args)]
#[command(group(ArgGroup::new("position").required(true).args(["frame", "time", "frames", "samples"])))]
pub struct FrameArgs {
    #[arg(help = "A completed Studio or Instant .cap project")]
    project_path: PathBuf,
    #[arg(long, help = "Zero-based frame index at the selected FPS")]
    frame: Option<u32>,
    #[arg(
        long,
        help = "Timeline seconds. Returns the frame containing this time"
    )]
    time: Option<f64>,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Contact sheet of 2 to 16 increasing frame indices, e.g. 0,29,30,31"
    )]
    frames: Vec<u32>,
    #[arg(
        long,
        help = "Contact sheet of 2 to 16 evenly spaced frames across the timeline"
    )]
    samples: Option<u32>,
    #[arg(long, default_value_t = 60, help = "Match this to the export FPS")]
    fps: u32,
    #[arg(
        long,
        help = "Resolution box per frame, preserving aspect ratio. Defaults to 1920x1080 or 480x270 per contact sheet tile"
    )]
    resolution: Option<String>,
    #[arg(long, short = 'o', help = "New PNG file to write")]
    output: PathBuf,
    #[arg(
        long,
        help = "Use the original display timeline before edits, including before any redactions"
    )]
    source: bool,
    #[arg(
        long,
        conflicts_with = "source",
        help = "Preview the Studio export's screen enhancement"
    )]
    enhance_screen: bool,
    #[arg(long, help = "Decode with FFmpeg instead of the platform decoder")]
    force_ffmpeg_decoder: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrameInfo {
    path: PathBuf,
    recording_type: &'static str,
    fps: u32,
    total_frames: u32,
    duration: f64,
    width: u32,
    height: u32,
    source: bool,
    #[serde(flatten)]
    view: View,
}

#[derive(Serialize)]
#[serde(untagged)]
enum View {
    Single(Position),
    Sheet {
        columns: u32,
        rows: u32,
        #[serde(rename = "tileWidth")]
        tile_width: u32,
        #[serde(rename = "tileHeight")]
        tile_height: u32,
        frames: Vec<Position>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Position {
    frame: u32,
    time: f64,
    segment_index: Option<usize>,
    recording_clip: Option<u32>,
    source_time: Option<f64>,
    held: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    transition: Option<Transition>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Transition {
    kind: ClipTransitionType,
    progress: f64,
    outgoing_segment_index: usize,
    outgoing_recording_clip: u32,
    outgoing_source_time: f64,
}

impl FrameArgs {
    pub async fn run(self, json: bool) -> Result<(), String> {
        let format = resolve_format(json, self.format);
        let result = self.render().await.and_then(|info| match format {
            OutputFormat::Json => write_json(&info),
            OutputFormat::Text => {
                let label = match &info.view {
                    View::Single(frame) => format!("Frame {} at {:.6}s", frame.frame, frame.time),
                    View::Sheet { frames, .. } => {
                        format!("Contact sheet with {} frames", frames.len())
                    }
                };
                println!(
                    "{label} ({}x{}): {}",
                    info.width,
                    info.height,
                    info.path.display()
                );
                Ok(())
            }
        });
        finish_json(format, result)
    }

    async fn render(self) -> Result<FrameInfo, String> {
        let sheet = self.samples.is_some() || !self.frames.is_empty();
        if self.fps == 0 {
            return Err("--fps must be positive".into());
        }
        let resolution = parse_resolution(self.resolution.as_deref().unwrap_or(if sheet {
            "480x270"
        } else {
            "1920x1080"
        }))?;
        if !self
            .output
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        {
            return Err("--output must be a new .png file".into());
        }
        if self.output.symlink_metadata().is_ok() {
            return Err(format!("Output already exists: {}", self.output.display()));
        }
        let (meta, mut config, recording_type) = frame_input(&self.project_path, self.source)?;
        if self.enhance_screen {
            if recording_type != "studio" {
                return Err("--enhance-screen requires a Studio project".into());
            }
            config.screen_enhancement = cap_project::ScreenEnhancement::on();
        }
        let base = ExporterBase::for_timeline_frame(
            meta,
            config,
            self.output.clone(),
            self.force_ffmpeg_decoder,
        )
        .await
        .map_err(|error| format!("Failed to prepare frame: {error}"))?;
        let project = base.render_config();
        let timeline = project.timeline.as_ref().ok_or("No video timeline")?;
        let duration = timeline.duration();
        let total_frames = base.total_frames(self.fps);
        let indices = if sheet {
            sheet_indices(self.frames, self.samples, total_frames)?
        } else {
            vec![frame_number(self.frame, self.time, self.fps)?]
        };
        if indices.iter().any(|&frame| frame >= total_frames)
            || self.time.is_some_and(|time| time >= duration)
        {
            return Err(format!(
                "Position outside timeline. Select a frame below {total_frames} or a time below {duration}s"
            ));
        }
        let mut frames = indices
            .iter()
            .map(|&frame| position(project, frame, self.fps))
            .collect::<Result<Vec<_>, _>>()?;
        let count = frames.len() as u32;
        let columns = (f64::from(count).sqrt().ceil()) as u32;
        let rows = count.div_ceil(columns);
        if sheet
            && u64::from(resolution.x) * u64::from(resolution.y)
                > 16_777_216 / u64::from(columns * rows)
        {
            return Err(
                "Contact sheet exceeds 16 megapixels. Reduce the resolution per frame".into(),
            );
        }
        let images = base
            .render_timeline_frames(&indices, self.fps, resolution)
            .await
            .map_err(|error| format!("Frame render failed: {error}"))?;
        let (width, height) = save_png(&images, columns, &self.output)?;
        let view = if sheet {
            View::Sheet {
                columns,
                rows,
                tile_width: width / columns,
                tile_height: height / rows,
                frames,
            }
        } else {
            View::Single(frames.pop().ok_or("Missing frame position")?)
        };
        Ok(FrameInfo {
            path: self.output,
            recording_type,
            fps: self.fps,
            total_frames,
            duration,
            width,
            height,
            source: self.source,
            view,
        })
    }
}

fn sheet_indices(frames: Vec<u32>, samples: Option<u32>, total: u32) -> Result<Vec<u32>, String> {
    if let Some(samples) = samples {
        if !(2..=16).contains(&samples) || samples > total {
            return Err(format!(
                "Choose 2 to 16 samples without exceeding the {total} available frames"
            ));
        }
        return Ok((0..samples)
            .map(|index| (u64::from(index) * u64::from(total - 1) / u64::from(samples - 1)) as u32)
            .collect());
    }
    if !(2..=16).contains(&frames.len()) || frames.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("Choose 2 to 16 unique frame indices in increasing order".into());
    }
    Ok(frames)
}

fn position(project: &ProjectConfiguration, frame: u32, fps: u32) -> Result<Position, String> {
    let time = f64::from(frame) / f64::from(fps);
    let Some(mapping) = project
        .timeline
        .as_ref()
        .and_then(|timeline| timeline.get_frame_mapping(time))
    else {
        if cap_rendering::timeline_tail_clip(project, time).is_none() {
            return Err("No source at the requested position".into());
        }
        return Ok(Position {
            frame,
            time,
            segment_index: None,
            recording_clip: None,
            source_time: None,
            held: false,
            transition: None,
        });
    };
    let (primary, transition) = match mapping {
        TimelineFrameMapping::Single { source, .. } | TimelineFrameMapping::Hold { source, .. } => {
            (source, None)
        }
        TimelineFrameMapping::Transition {
            incoming,
            outgoing,
            kind,
            progress,
            ..
        } => (
            incoming,
            Some(Transition {
                kind,
                progress,
                outgoing_segment_index: outgoing.segment_index,
                outgoing_recording_clip: outgoing.segment.recording_clip,
                outgoing_source_time: outgoing.source_time,
            }),
        ),
    };
    Ok(Position {
        frame,
        time,
        segment_index: Some(primary.segment_index),
        recording_clip: Some(primary.segment.recording_clip),
        source_time: Some(primary.source_time),
        held: matches!(mapping, TimelineFrameMapping::Hold { .. }),
        transition,
    })
}

fn frame_input(
    path: &Path,
    source: bool,
) -> Result<(RecordingMeta, ProjectConfiguration, &'static str), String> {
    let mut meta = RecordingMeta::load_for_project(path)
        .map_err(|error| format!("Failed to load recording metadata: {error}"))?;
    match &meta.inner {
        RecordingMetaInner::Studio(studio) => {
            if !matches!(studio.status(), StudioRecordingStatus::Complete) {
                return Err(
                    "Finish or recover the Studio recording before rendering frames".into(),
                );
            }
            let config = if source {
                source_config()
            } else {
                studio_render_config(&meta)?
            };
            Ok((meta, config, "studio"))
        }
        RecordingMetaInner::Instant(InstantRecordingMeta::Complete { fps, .. }) if *fps > 0 => {
            if !instant_input_metadata(path)?.is_some_and(|entry| entry.is_dir())
                || !instant_input_metadata(&path.join("content"))?
                    .is_some_and(|entry| entry.is_dir())
                || !instant_input_metadata(&meta.output_path())?
                    .is_some_and(|entry| entry.is_file() && entry.len() > 0)
            {
                return Err("Instant recording has no completed content/output.mp4".into());
            }
            meta.inner = RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::SingleSegment {
                segment: SingleSegment {
                    display: VideoMeta {
                        path: "content/output.mp4".into(),
                        fps: *fps,
                        start_time: None,
                        device_id: None,
                    },
                    camera: None,
                    audio: None,
                    cursor: None,
                },
            }));
            Ok((meta, source_config(), "instant"))
        }
        RecordingMetaInner::Instant(_) => {
            Err("Finish or recover the Instant recording before rendering frames".into())
        }
    }
}

fn source_config() -> ProjectConfiguration {
    let mut config = ProjectConfiguration::default();
    config.camera.hide = true;
    config.cursor.hide = true;
    config
}

fn frame_number(frame: Option<u32>, time: Option<f64>, fps: u32) -> Result<u32, String> {
    if fps == 0 {
        return Err("--fps must be positive".into());
    }
    match (frame, time) {
        (Some(frame), None) => Ok(frame),
        (None, Some(time)) if time.is_finite() && time >= 0.0 => {
            let fps = f64::from(fps);
            let estimate = (time * fps).floor() as u32;
            if f64::from(estimate) / fps > time {
                Ok(estimate.saturating_sub(1))
            } else if f64::from(estimate.saturating_add(1)) / fps <= time {
                Ok(estimate.saturating_add(1))
            } else {
                Ok(estimate)
            }
        }
        (None, Some(_)) => Err("--time must be finite and non-negative".into()),
        _ => Err("Choose exactly one of --frame or --time".into()),
    }
}

fn save_png(frames: &[RenderedFrame], columns: u32, output: &Path) -> Result<(u32, u32), String> {
    let first = frames.first().ok_or("No frames rendered")?;
    if columns == 0 || columns as usize > frames.len() || first.width == 0 || first.height == 0 {
        return Err("Invalid PNG layout".into());
    }
    let rows = (frames.len() as u32).div_ceil(columns);
    let width = first
        .width
        .checked_mul(columns)
        .ok_or("Invalid PNG width")?;
    let height = first.height.checked_mul(rows).ok_or("Invalid PNG height")?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > 8192 * 8192 {
        return Err("PNG exceeds 64 megapixels. Reduce the resolution".into());
    }
    let mut rgba = vec![0; pixels as usize * 4];
    let row_bytes = first.width as usize * 4;
    for (index, frame) in frames.iter().enumerate() {
        let stride = frame.padded_bytes_per_row as usize;
        let tile_height = frame.height as usize;
        if frame.width != first.width
            || frame.height != first.height
            || stride < row_bytes
            || frame.data.len() / stride < tile_height
        {
            return Err("Invalid rendered frame dimensions or stride".into());
        }
        let top = index / columns as usize * tile_height;
        let left = index % columns as usize * row_bytes;
        for (y, row) in frame
            .data
            .chunks_exact(stride)
            .take(tile_height)
            .enumerate()
        {
            let offset = (top + y) * width as usize * 4 + left;
            rgba[offset..offset + row_bytes].copy_from_slice(&row[..row_bytes]);
        }
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("Failed to stage PNG: {error}"))?;
    PngEncoder::new(&mut temporary)
        .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|error| format!("Failed to encode PNG: {error}"))?;
    temporary
        .persist_noclobber(output)
        .map_err(|error| format!("Failed to save {}: {error}", output.display()))?;
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn position_is_required_and_exclusive() {
        let args = [
            "cap", "project", "frame", "demo.cap", "--output", "test.png",
        ];
        let parse = |extra: &[&str]| crate::Cli::try_parse_from(args.iter().chain(extra.iter()));
        assert!(parse(&[]).is_err());
        assert!(parse(&["--time", "0", "--frame", "0"]).is_err());
        assert!(parse(&["--frame", "0", "--json"]).is_ok());
        assert!(parse(&["--frames", "4,6,8"]).is_ok());
        assert!(parse(&["--samples", "6", "--frame", "1"]).is_err());
        assert!(parse(&["--samples", "6", "--frames", "4,6,8"]).is_err());
        assert!(parse(&["--time", "1.2", "--source"]).is_ok());
    }

    #[test]
    fn frames_round_trip_even_when_timestamp_multiplication_rounds_down() {
        for fps in [24, 25, 30, 60, 120] {
            for frame in 1..5_000 {
                let time = f64::from(frame) / f64::from(fps);
                assert_eq!(frame_number(None, Some(time), fps).unwrap(), frame);
                assert_eq!(
                    frame_number(None, Some(time.next_down()), fps).unwrap(),
                    frame - 1
                );
            }
        }
        assert_eq!(frame_number(None, Some(0.099), 30).unwrap(), 2);
        assert_eq!(frame_number(Some(0), None, 60).unwrap(), 0);
    }

    #[test]
    fn instant_frames_never_finalize_or_repair_an_incomplete_recording() {
        let dir = tempfile::tempdir().unwrap();
        let metadata = dir.path().join("recording-meta.json");
        let movie = dir.path().join("content/output.mp4");
        std::fs::create_dir(dir.path().join("content")).unwrap();
        std::fs::write(&metadata, br#"{"pretty_name":"Pending","recording":true}"#).unwrap();
        std::fs::write(&movie, b"unfinished").unwrap();
        assert!(frame_input(dir.path(), false).is_err());
        assert_eq!(std::fs::read(&movie).unwrap(), b"unfinished");
        std::fs::write(&metadata, br#"{"pretty_name":"Done","fps":30}"#).unwrap();
        std::fs::remove_file(&movie).unwrap();
        assert!(frame_input(dir.path(), false).is_err());
        assert!(!movie.exists());
    }

    #[test]
    fn malformed_edits_cannot_silently_fall_back_to_an_unredacted_frame() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("recording-meta.json"),
            br#"{"pretty_name":"Demo","segments":[{"display":{"path":"display.mp4","fps":30}}]}"#,
        )
        .unwrap();
        let path = dir.path().join("project-config.json");
        std::fs::write(&path, b"broken").unwrap();
        assert!(frame_input(dir.path(), false).is_err());
        let (_, config, kind) = frame_input(dir.path(), true).unwrap();
        assert_eq!(kind, "studio");
        assert!(config.camera.hide && config.cursor.hide && config.timeline.is_none());
        assert_eq!(std::fs::read(path).unwrap(), b"broken");
    }

    #[test]
    fn invalid_positions_fail_before_rendering() {
        for time in [f64::NAN, f64::INFINITY, -0.5] {
            assert!(frame_number(None, Some(time), 60).is_err());
        }
        assert!(frame_number(Some(1), None, 0).is_err());
    }

    fn padded_frame() -> RenderedFrame {
        RenderedFrame {
            data: std::sync::Arc::new(vec![1, 2, 3, 255, 8, 8, 8, 8, 4, 5, 6, 100, 9, 9, 9, 9]),
            width: 1,
            height: 2,
            padded_bytes_per_row: 8,
            frame_number: 3,
            target_time_ns: 0,
        }
    }

    #[test]
    fn png_preserves_rgba_without_padding_and_cannot_replace_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.png");
        save_png(&[padded_frame()], 1, &path).unwrap();
        let png = image::open(&path).unwrap().into_rgba8();
        assert_eq!(png.dimensions(), (1, 2));
        assert_eq!(png.as_raw(), &[1, 2, 3, 255, 4, 5, 6, 100]);
        std::fs::write(&path, b"existing").unwrap();
        assert!(save_png(&[padded_frame()], 1, &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn sheets_include_endpoints_and_require_unique_frames() {
        assert_eq!(sheet_indices(vec![], Some(4), 11).unwrap(), [0, 3, 6, 10]);
        assert_eq!(
            sheet_indices(vec![], Some(2), u32::MAX).unwrap(),
            [0, u32::MAX - 1]
        );
        assert!(sheet_indices(vec![], Some(16), 15).is_err());
        assert!(sheet_indices(vec![], Some(17), 25).is_err());
        assert!(sheet_indices(vec![8, 8], None, 10).is_err());
        assert!(sheet_indices(vec![8, 7], None, 10).is_err());
    }

    #[test]
    fn narration_and_overlay_tails_have_no_source_in_frames_or_contact_sheets() {
        for track in ["audioSegments", "imageSegments"] {
            let project: ProjectConfiguration = serde_json::from_value(json!({
                "timeline": {
                    "segments": [{"recordingSegment": 2, "start": 4, "end": 5, "timescale": 1}],
                    "zoomSegments": [],
                    (track): [{"start": 0.5, "end": 2, "path": "asset"}]
                }
            }))
            .unwrap();
            let timeline = project.timeline.as_ref().unwrap();
            assert_eq!(timeline.video_duration(), 1.0);
            assert_eq!(timeline.duration(), 2.0);
            let tail = position(&project, 30, 30).unwrap();
            assert_eq!(
                serde_json::to_value(tail).unwrap(),
                json!({
                    "frame": 30, "time": 1.0, "segmentIndex": null,
                    "recordingClip": null, "sourceTime": null, "held": false
                })
            );
            let frames = sheet_indices(vec![], Some(3), 60)
                .unwrap()
                .into_iter()
                .map(|frame| position(&project, frame, 30))
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(frames[0].source_time, Some(4.0));
            assert_eq!(frames[1].segment_index, Some(0));
            assert_eq!(frames[1].recording_clip, Some(2));
            assert_eq!(frames[2].frame, 59);
            assert_eq!(frames[2].source_time, None);
            assert!(position(&project, 60, 30).is_err());
        }
    }

    #[test]
    fn a_closing_title_holds_the_last_source_before_an_independent_tail() {
        let project: ProjectConfiguration = serde_json::from_value(json!({
            "timeline": {
                "segments": [{"start": 0, "end": 1, "timescale": 1}],
                "zoomSegments": [],
                "textSegments": [{"start": 1, "end": 2, "layout": "fullscreen"}],
                "audioSegments": [{"start": 0, "end": 3, "path": "voice.wav"}]
            }
        }))
        .unwrap();
        let title = position(&project, 30, 30).unwrap();
        assert!(title.held);
        assert_eq!(title.source_time, Some(1.0_f64.next_down()));
        assert_eq!(position(&project, 60, 30).unwrap().source_time, None);
        assert!(position(&source_config(), 60, 30).is_err());
    }

    #[test]
    fn sheets_use_row_major_tiles_without_readback_padding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sheet.png");
        let frames = [1, 2, 3].map(|value| {
            let mut frame = padded_frame();
            std::sync::Arc::make_mut(&mut frame.data)[0] = value;
            frame
        });
        assert_eq!(save_png(&frames, 2, &path).unwrap(), (2, 4));
        let sheet = image::open(path).unwrap().into_rgba8();
        assert_eq!(sheet.get_pixel(1, 0)[0], 2);
        assert_eq!(sheet.get_pixel(0, 2)[0], 3);
        assert_eq!(sheet.get_pixel(1, 3)[3], 0);
    }

    #[test]
    fn truncated_readbacks_leave_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.png");
        let mut frame = padded_frame();
        frame.height = 3;
        assert!(save_png(&[frame], 1, &path).is_err());
        assert!(!path.exists());
    }
}
