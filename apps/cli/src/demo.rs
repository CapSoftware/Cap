use std::path::{Path, PathBuf};

use cap_director::{
    BeatSheet, CompileOptions, ElementHint, GrayFrame, Logo, MusicTrack, ShotReport, SignalInput,
    Signals, Style, VisualSample,
};
use cap_project::{
    CursorEvents, KeyboardEvents, ProjectConfiguration, RecordingMeta, RecordingMetaInner,
    StudioRecordingMeta,
};
use cap_rendering::ProjectRecordingsMeta;
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{OutputFormat, credentials, finish_json, resolve_format, write_json};

const ANALYSIS_FPS: f64 = 10.0;
const ANALYSIS_WIDTH: u32 = 192;
const FRAME_WIDTH: u32 = 1280;
const FRAME_JPEG_QUALITY: u8 = 82;
const PLANNER_FRAME_WIDTH: u32 = 960;
const PLANNER_FRAME_JPEG_QUALITY: u8 = 72;
const PLANNER_MAX_FRAMES: usize = 24;
const DECODE_THREADS: usize = 4;
const WORK_DIR: &str = "director";
const ELEMENTS_FILE: &str = "director-elements.json";
const BACKUP_FILE: &str = "project-config.before-demo.json";
const PLAN_TIMEOUT_SECS: u64 = 180;
const VISUAL_CACHE_VERSION: u32 = 3;

/// What kind of film to make, which sets how it is paced and shot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum StyleArg {
    /// Short and punchy: the few steps that sell it
    Demo,
    /// Every step in order, unhurried, with a caption on each
    Tutorial,
    /// An announcement: big lines, bold moves, cut to the music
    Launch,
}

impl StyleArg {
    fn style(self) -> Style {
        match self {
            Self::Demo => Style::Demo,
            Self::Tutorial => Style::Tutorial,
            Self::Launch => Style::Launch,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Demo => "demo",
            Self::Tutorial => "tutorial",
            Self::Launch => "launch",
        }
    }
}

#[derive(Args)]
pub struct DemoArgs {
    #[command(subcommand)]
    command: DemoCommands,
}

#[derive(Subcommand)]
enum DemoCommands {
    /// Turn a recording into an edited demo in one step
    Auto(AutoArgs),
    /// Read what happened in a recording as numbered moments
    Signals(SignalsArgs),
    /// Write a beat sheet for a recording
    Plan(PlanArgs),
    /// Apply a beat sheet to a recording's timeline
    Apply(ApplyArgs),
    /// Put back the timeline a recording had before the demo edit
    Undo(ProjectOnly),
    /// Print how to write a beat sheet
    Guide(GuideArgs),
}

#[derive(Args)]
struct ProjectOnly {
    /// Path to the '.cap' project
    project_path: PathBuf,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Args)]
struct GuideArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Args)]
struct SignalsArgs {
    /// Path to the '.cap' project
    project_path: PathBuf,
    /// Also write a frame of every moment as JPEG files into this folder
    #[arg(long)]
    frames: Option<PathBuf>,
    /// Write only the smaller set of frames Cap's own planner is sent
    #[arg(long, requires = "frames")]
    planner_frames: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
}

#[derive(Args)]
struct PlanArgs {
    /// Path to the '.cap' project
    project_path: PathBuf,
    /// What the demo should show, in a sentence
    #[arg(long)]
    goal: Option<String>,
    /// The kind of film: demo (default) or tutorial
    #[arg(long, value_enum)]
    style: Option<StyleArg>,
    /// Plan on this machine from the signals alone, without a model
    #[arg(long)]
    local: bool,
    /// Write the beat sheet to this file instead of stdout
    #[arg(long, short)]
    output: Option<PathBuf>,
}

#[derive(Args)]
struct ApplyArgs {
    /// Path to the '.cap' project
    project_path: PathBuf,
    /// Beat sheet JSON file, or '-' for stdin
    #[arg(long)]
    plan: PathBuf,
    /// The kind of film, overriding the beat sheet: demo or tutorial
    #[arg(long, value_enum)]
    style: Option<StyleArg>,
    /// Music file to lay under the demo
    #[arg(long)]
    music: Option<PathBuf>,
    /// The music's tempo as 'seconds-between-beats:first-beat', so cards cut on the beat
    #[arg(long)]
    beat: Option<String>,
    /// Logo image shown over the closing card
    #[arg(long)]
    logo: Option<PathBuf>,
    /// Font family for cards and captions
    #[arg(long)]
    font: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Args)]
struct AutoArgs {
    /// Path to the '.cap' project
    project_path: PathBuf,
    /// What the demo should show, in a sentence
    #[arg(long)]
    goal: Option<String>,
    /// The kind of film: demo (default) or tutorial
    #[arg(long, value_enum)]
    style: Option<StyleArg>,
    /// Plan on this machine from the signals alone, without a model
    #[arg(long)]
    local: bool,
    /// Music file to lay under the demo
    #[arg(long)]
    music: Option<PathBuf>,
    /// Font family for cards and captions
    #[arg(long)]
    font: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

impl DemoArgs {
    pub async fn run(self, json: bool) -> Result<(), String> {
        match self.command {
            DemoCommands::Guide(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, guide(format))
            }
            DemoCommands::Signals(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, run_signals(args))
            }
            DemoCommands::Plan(args) => {
                let format = if json {
                    OutputFormat::Json
                } else {
                    OutputFormat::Text
                };
                finish_json(format, run_plan(args).await)
            }
            DemoCommands::Apply(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, run_apply(args, format))
            }
            DemoCommands::Undo(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, undo(&args.project_path, format))
            }
            DemoCommands::Auto(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, run_auto(args, format).await)
            }
        }
    }
}

struct LoadedClip {
    index: u32,
    display: PathBuf,
    duration: f64,
    width: u32,
    height: u32,
    cursor: CursorEvents,
    keyboard: KeyboardEvents,
    elements: Vec<ElementHint>,
}

#[derive(Deserialize)]
struct ElementsFile {
    #[serde(default)]
    events: Vec<ElementHint>,
}

fn load_clips(project_path: &Path) -> Result<Vec<LoadedClip>, String> {
    let meta = RecordingMeta::load_for_project(project_path)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    let RecordingMetaInner::Studio(studio) = &meta.inner else {
        return Err("Demos are made from Studio recordings".to_string());
    };
    let StudioRecordingMeta::MultipleSegments { inner } = studio.as_ref() else {
        return Err(
            "This recording uses an older layout; open it in Cap once, then try again".to_string(),
        );
    };
    let recordings = ProjectRecordingsMeta::new(&meta.project_path, studio)?;
    let elements = std::fs::read(project_path.join(ELEMENTS_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ElementsFile>(&bytes).ok())
        .map(|file| file.events)
        .unwrap_or_default();

    Ok(inner
        .segments
        .iter()
        .zip(&recordings.segments)
        .enumerate()
        .map(|(index, (segment, recording))| LoadedClip {
            index: index as u32,
            display: meta.path(&segment.display.path),
            duration: recording.display.duration,
            width: recording.display.width,
            height: recording.display.height,
            cursor: segment.cursor_events(&meta),
            keyboard: segment.keyboard_events(&meta),
            elements: if index == 0 {
                elements.clone()
            } else {
                Vec::new()
            },
        })
        .collect())
}

struct WantedFrame {
    time: f64,
    path: PathBuf,
}

#[derive(Clone, Copy)]
struct FrameFormat {
    width: u32,
    quality: u8,
}

const FULL_FRAMES: FrameFormat = FrameFormat {
    width: FRAME_WIDTH,
    quality: FRAME_JPEG_QUALITY,
};
const PLANNER_FRAMES: FrameFormat = FrameFormat {
    width: PLANNER_FRAME_WIDTH,
    quality: PLANNER_FRAME_JPEG_QUALITY,
};

/// One pass over a screen track: small grayscale frames at `ANALYSIS_FPS`
/// when `analyze` is set, and a JPEG of the first frame at or after each
/// wanted time.
fn scan_video(
    display: &Path,
    analyze: bool,
    wanted: &mut [WantedFrame],
    frame: FrameFormat,
) -> Result<Vec<GrayFrame>, String> {
    wanted.sort_by(|a, b| a.time.total_cmp(&b.time));
    let mut input = ffmpeg::format::input(&display).map_err(|e| format!("open video: {e}"))?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or("no video stream")?;
    let stream_index = stream.index();
    let time_base = stream.time_base();
    let seconds_per_tick =
        f64::from(time_base.numerator()) / f64::from(time_base.denominator()).max(1.0);
    let first_tick = match stream.start_time() {
        ffmpeg::ffi::AV_NOPTS_VALUE => 0,
        start => start,
    };

    let mut context = ffmpeg::codec::Context::from_parameters(stream.parameters())
        .map_err(|e| format!("video params: {e}"))?;
    context.set_threading(ffmpeg::threading::Config::count(DECODE_THREADS));
    let mut decoder = context
        .decoder()
        .video()
        .map_err(|e| format!("video decoder: {e}"))?;
    decoder.set_packet_time_base(time_base);
    if decoder.width() == 0 || decoder.height() == 0 {
        return Err("The screen track has no picture".to_string());
    }

    let scaled_height = |width: u32| {
        ((u64::from(decoder.height()) * u64::from(width) / u64::from(decoder.width())).max(2)
            as u32
            / 2)
            * 2
    };
    let gray_size = (ANALYSIS_WIDTH, scaled_height(ANALYSIS_WIDTH));
    let frame_width = frame.width.min(decoder.width() / 2 * 2);
    let frame_size = (frame_width, scaled_height(frame_width));
    let mut gray_scaler = ffmpeg::software::scaling::context::Context::get(
        decoder.format(),
        decoder.width(),
        decoder.height(),
        ffmpeg::format::Pixel::GRAY8,
        gray_size.0,
        gray_size.1,
        ffmpeg::software::scaling::flag::Flags::AREA,
    )
    .map_err(|e| format!("create scaler: {e}"))?;
    let mut frame_scaler = ffmpeg::software::scaling::context::Context::get(
        decoder.format(),
        decoder.width(),
        decoder.height(),
        ffmpeg::format::Pixel::RGB24,
        frame_size.0,
        frame_size.1,
        ffmpeg::software::scaling::flag::Flags::BICUBIC,
    )
    .map_err(|e| format!("create scaler: {e}"))?;

    let mut frames = Vec::new();
    let mut next_sample = 0.0f64;
    let mut next_wanted = 0usize;
    let mut decoded = ffmpeg::frame::Video::empty();
    let mut gray = ffmpeg::frame::Video::empty();
    let mut color = ffmpeg::frame::Video::empty();
    let mut drain = |decoder: &mut ffmpeg::decoder::Video,
                     frames: &mut Vec<GrayFrame>,
                     wanted: &[WantedFrame]|
     -> Result<bool, String> {
        while decoder.receive_frame(&mut decoded).is_ok() {
            let ticks = decoded
                .timestamp()
                .or_else(|| decoded.pts())
                .unwrap_or(first_tick);
            let time = (ticks - first_tick) as f64 * seconds_per_tick;
            if analyze && time + 1e-6 >= next_sample {
                next_sample = (time + 1.0 / ANALYSIS_FPS).max(next_sample + 1.0 / ANALYSIS_FPS);
                gray_scaler
                    .run(&decoded, &mut gray)
                    .map_err(|e| format!("scale frame: {e}"))?;
                let stride = gray.stride(0);
                let (width, height) = (gray_size.0 as usize, gray_size.1 as usize);
                let mut data = Vec::with_capacity(width * height);
                for row in gray.data(0).chunks(stride).take(height) {
                    data.extend_from_slice(&row[..width]);
                }
                frames.push(GrayFrame {
                    t: time,
                    width,
                    height,
                    data,
                });
            }
            while let Some(want) = wanted.get(next_wanted)
                && time + 1e-6 >= want.time
            {
                next_wanted += 1;
                frame_scaler
                    .run(&decoded, &mut color)
                    .map_err(|e| format!("scale frame: {e}"))?;
                let stride = color.stride(0);
                let (width, height) = (frame_size.0 as usize, frame_size.1 as usize);
                let mut data = Vec::with_capacity(width * height * 3);
                for row in color.data(0).chunks(stride).take(height) {
                    data.extend_from_slice(&row[..width * 3]);
                }
                let file = std::fs::File::create(&want.path)
                    .map_err(|e| format!("write {}: {e}", want.path.display()))?;
                image::codecs::jpeg::JpegEncoder::new_with_quality(
                    std::io::BufWriter::new(file),
                    frame.quality,
                )
                .encode(
                    &data,
                    frame_size.0,
                    frame_size.1,
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| format!("encode frame: {e}"))?;
            }
            if !analyze && next_wanted >= wanted.len() {
                return Ok(false);
            }
        }
        Ok(true)
    };

    for (stream, packet) in input.packets() {
        if stream.index() != stream_index {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        if !drain(&mut decoder, &mut frames, wanted)? {
            return Ok(frames);
        }
    }
    if decoder.send_eof().is_ok() {
        drain(&mut decoder, &mut frames, wanted)?;
    }
    Ok(frames)
}

#[derive(Serialize, Deserialize)]
struct VisualCache {
    #[serde(default)]
    version: u32,
    bytes: u64,
    modified: u64,
    #[serde(default)]
    luma: Option<f32>,
    samples: Vec<VisualSample>,
}

fn file_identity(path: &Path) -> (u64, u64) {
    std::fs::metadata(path)
        .map(|meta| {
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_secs());
            (meta.len(), modified)
        })
        .unwrap_or_default()
}

fn visual_track(
    project_path: &Path,
    clip: &LoadedClip,
) -> Result<(Vec<VisualSample>, Option<f32>), String> {
    let cache_path = project_path
        .join(WORK_DIR)
        .join(format!("visual-{}.json", clip.index));
    let (bytes, modified) = file_identity(&clip.display);
    if let Some(cache) = std::fs::read(&cache_path)
        .ok()
        .and_then(|data| serde_json::from_slice::<VisualCache>(&data).ok())
        .filter(|cache| {
            cache.version == VISUAL_CACHE_VERSION
                && cache.bytes == bytes
                && cache.modified == modified
        })
    {
        return Ok((cache.samples, cache.luma));
    }
    let frames = scan_video(&clip.display, true, &mut [], FULL_FRAMES)?;
    let samples = cap_director::visual_samples(&frames);
    let pixels: usize = frames.iter().map(|frame| frame.data.len()).sum();
    let luma = (pixels > 0).then(|| {
        let sum: u64 = frames
            .iter()
            .flat_map(|frame| &frame.data)
            .map(|value| u64::from(*value))
            .sum();
        (sum as f64 / pixels as f64 / 255.0) as f32
    });
    if std::fs::create_dir_all(project_path.join(WORK_DIR)).is_ok() {
        let cache = VisualCache {
            version: VISUAL_CACHE_VERSION,
            bytes,
            modified,
            luma,
            samples: samples.clone(),
        };
        if let Ok(data) = serde_json::to_vec(&cache) {
            let _ = std::fs::write(&cache_path, data);
        }
    }
    Ok((samples, luma))
}

fn signals_for(project_path: &Path) -> Result<(Signals, Vec<LoadedClip>), String> {
    let clips = load_clips(project_path)?;
    let visual = clips
        .iter()
        .map(|clip| visual_track(project_path, clip))
        .collect::<Result<Vec<_>, _>>()?;
    let inputs: Vec<SignalInput<'_>> = clips
        .iter()
        .zip(&visual)
        .map(|(clip, (visual, luma))| SignalInput {
            clip: clip.index,
            duration: clip.duration,
            frame_width: clip.width,
            frame_height: clip.height,
            cursor: &clip.cursor,
            keyboard: &clip.keyboard,
            luma: *luma,
            visual,
            elements: &clip.elements,
        })
        .collect();
    Ok((cap_director::analyze(&inputs), clips))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentFrame {
    pub moment: u32,
    pub when: &'static str,
    pub time: f64,
    pub path: PathBuf,
}

/// Which frames to write: every moment's action and result, or the most
/// telling frames that fit in one request to the planner (results of the
/// heaviest moments first, then their actions).
fn frame_picks(signals: &Signals, limit: Option<usize>) -> Vec<(u32, &'static str)> {
    let mut picks = Vec::new();
    let Some(limit) = limit else {
        for moment in &signals.moments {
            picks.push((moment.id, "action"));
            picks.push((moment.id, "result"));
        }
        return picks;
    };
    let mut ranked: Vec<_> = signals.moments.iter().collect();
    ranked.sort_by(|a, b| b.weight.total_cmp(&a.weight).then(a.id.cmp(&b.id)));
    for when in ["result", "action"] {
        for moment in &ranked {
            if picks.len() < limit {
                picks.push((moment.id, when));
            }
        }
    }
    picks
}

fn write_frames(
    signals: &Signals,
    clips: &[LoadedClip],
    dir: &Path,
    format: FrameFormat,
    limit: Option<usize>,
) -> Result<Vec<MomentFrame>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let picks = frame_picks(signals, limit);
    let mut written = Vec::new();
    for clip in clips {
        let mut wanted = Vec::new();
        for moment in signals.moments.iter().filter(|m| m.clip == clip.index) {
            let last = (clip.duration - 0.1).max(0.0);
            for (when, time) in [
                ("action", moment.at.min(last)),
                ("result", (moment.end - 0.05).clamp(0.0, last)),
            ] {
                if !picks.contains(&(moment.id, when)) {
                    continue;
                }
                let path = dir.join(format!("moment-{:02}-{when}.jpg", moment.id));
                wanted.push(WantedFrame {
                    time,
                    path: path.clone(),
                });
                written.push(MomentFrame {
                    moment: moment.id,
                    when,
                    time,
                    path,
                });
            }
        }
        scan_video(&clip.display, false, &mut wanted, format)?;
    }
    Ok(written)
}

pub fn signals_value(
    project_path: &Path,
    frames: Option<&Path>,
    for_planner: bool,
) -> Result<Value, String> {
    let (signals, clips) = signals_for(project_path)?;
    let frames = match frames {
        Some(dir) if for_planner => write_frames(
            &signals,
            &clips,
            dir,
            PLANNER_FRAMES,
            Some(PLANNER_MAX_FRAMES),
        )?,
        Some(dir) => write_frames(&signals, &clips, dir, FULL_FRAMES, None)?,
        None => Vec::new(),
    };
    let mut value = serde_json::to_value(signals.brief()).map_err(|e| e.to_string())?;
    if !frames.is_empty() {
        value["frames"] = serde_json::to_value(frames).map_err(|e| e.to_string())?;
    }
    Ok(value)
}

fn run_signals(args: SignalsArgs) -> Result<(), String> {
    write_json(&signals_value(
        &args.project_path,
        args.frames.as_deref(),
        args.planner_frames,
    )?)
}

fn guide(format: OutputFormat) -> Result<(), String> {
    match format {
        OutputFormat::Json => write_json(&json!({ "guide": cap_director::guide::PLANNER_GUIDE })),
        OutputFormat::Text => {
            println!("{}", cap_director::guide::PLANNER_GUIDE);
            Ok(())
        }
    }
}

fn load_base(project_path: &Path) -> Result<ProjectConfiguration, String> {
    match ProjectConfiguration::load(project_path) {
        Ok(config) => Ok(config),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(ProjectConfiguration::for_new_project())
        }
        Err(e) => Err(format!("Failed to load project config: {e}")),
    }
}

fn music_track(project_path: &Path, music: Option<&Path>) -> Result<Option<MusicTrack>, String> {
    let Some(source) = music else {
        return Ok(None);
    };
    let input = ffmpeg::format::input(&source).map_err(|e| format!("open music: {e}"))?;
    let duration = input.duration() as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE);
    if !duration.is_finite() || duration <= 0.0 {
        return Err("The music file has no length".to_string());
    }
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("music");
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mp3");
    let relative = format!("assets/audio/demo-{stem}.{extension}");
    let target = project_path.join(&relative);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create audio folder: {e}"))?;
    }
    std::fs::copy(source, &target).map_err(|e| format!("copy music: {e}"))?;
    Ok(Some(MusicTrack {
        path: relative,
        name: stem.to_string(),
        duration,
        beat: None,
    }))
}

/// What a film can carry besides its beat sheet.
#[derive(Default)]
pub struct Extras<'a> {
    pub music: Option<&'a Path>,
    /// Seconds between beats and where the first one falls.
    pub beat: Option<[f64; 2]>,
    pub logo: Option<&'a Path>,
    pub font: Option<String>,
}

fn parse_beat(value: &str) -> Result<[f64; 2], String> {
    let parsed = value
        .split_once(':')
        .and_then(|(every, first)| Some([every.trim().parse().ok()?, first.trim().parse().ok()?]));
    parsed
        .filter(|[every, first]: &[f64; 2]| *every > 0.2 && *every < 4.0 && *first >= 0.0)
        .ok_or_else(|| {
            "--beat takes 'seconds-between-beats:first-beat', such as 0.5:0.12".to_string()
        })
}

fn logo_image(project_path: &Path, logo: Option<&Path>) -> Result<Option<Logo>, String> {
    let Some(source) = logo else {
        return Ok(None);
    };
    let input = ffmpeg::format::input(&source).map_err(|e| format!("open logo: {e}"))?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or("The logo is not an image")?;
    let parameters = stream.parameters();
    let (width, height) = unsafe {
        let raw = parameters.as_ptr();
        ((*raw).width, (*raw).height)
    };
    if width <= 0 || height <= 0 {
        return Err("The logo has no size".to_string());
    }
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("png");
    let relative = format!("assets/images/demo-logo.{extension}");
    let target = project_path.join(&relative);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create image folder: {e}"))?;
    }
    std::fs::copy(source, &target).map_err(|e| format!("copy logo: {e}"))?;
    Ok(Some(Logo {
        path: relative,
        aspect: f64::from(width) / f64::from(height),
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    pub project_path: PathBuf,
    pub duration: f64,
    pub shots: Vec<ShotReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

pub fn apply_sheet(
    project_path: &Path,
    sheet: &BeatSheet,
    extras: Extras<'_>,
) -> Result<Applied, String> {
    let (signals, _) = signals_for(project_path)?;
    let config_path = project_path.join("project-config.json");
    let backup_path = project_path.join(BACKUP_FILE);
    let base = if backup_path.exists() {
        let bytes = std::fs::read(&backup_path).map_err(|e| format!("read backup: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("read backup: {e}"))?
    } else {
        let base = load_base(project_path)?;
        if config_path.exists() {
            std::fs::copy(&config_path, &backup_path)
                .map_err(|e| format!("Failed to keep the current timeline: {e}"))?;
        }
        base
    };
    let options = CompileOptions {
        music: music_track(project_path, extras.music)?.map(|music| MusicTrack {
            beat: extras.beat,
            ..music
        }),
        font_family: extras.font,
        logo: logo_image(project_path, extras.logo)?,
    };
    let compiled = cap_director::compile(&base, &signals, sheet, &options)?;
    compiled
        .config
        .write(project_path)
        .map_err(|e| format!("Failed to write project config: {e}"))?;
    Ok(Applied {
        project_path: project_path.to_path_buf(),
        duration: compiled.duration,
        shots: compiled.shots,
        notes: compiled.notes,
    })
}

fn print_applied(applied: &Applied, format: OutputFormat) -> Result<(), String> {
    match format {
        OutputFormat::Json => write_json(applied),
        OutputFormat::Text => {
            println!(
                "Demo timeline written: {:.1} s, {} shots",
                applied.duration,
                applied.shots.len()
            );
            for shot in &applied.shots {
                println!("  {:>5.1} to {:>5.1}  {}", shot.start, shot.end, shot.shot);
            }
            for note in &applied.notes {
                println!("  {note}");
            }
            Ok(())
        }
    }
}

fn read_sheet(path: &Path) -> Result<BeatSheet, String> {
    let json = if path == Path::new("-") {
        std::io::read_to_string(std::io::stdin()).map_err(|e| format!("read stdin: {e}"))?
    } else {
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?
    };
    BeatSheet::from_json(&json)
}

fn run_apply(args: ApplyArgs, format: OutputFormat) -> Result<(), String> {
    let mut sheet = read_sheet(&args.plan)?;
    if let Some(style) = args.style {
        sheet.look.style = style.style();
    }
    let applied = apply_sheet(
        &args.project_path,
        &sheet,
        Extras {
            music: args.music.as_deref(),
            beat: args.beat.as_deref().map(parse_beat).transpose()?,
            logo: args.logo.as_deref(),
            font: args.font,
        },
    )?;
    print_applied(&applied, format)
}

fn undo(project_path: &Path, format: OutputFormat) -> Result<(), String> {
    let backup_path = project_path.join(BACKUP_FILE);
    let config_path = project_path.join("project-config.json");
    if backup_path.exists() {
        std::fs::rename(&backup_path, &config_path)
            .map_err(|e| format!("Failed to restore the timeline: {e}"))?;
    } else {
        return Err("This recording has no demo edit to undo".to_string());
    }
    match format {
        OutputFormat::Json => write_json(&json!({ "ok": true })),
        OutputFormat::Text => {
            println!("Timeline restored");
            Ok(())
        }
    }
}

async fn cloud_plan(
    project_path: &Path,
    signals: &Signals,
    clips: &[LoadedClip],
    goal: Option<&str>,
    style: Option<StyleArg>,
) -> Result<BeatSheet, String> {
    use base64::Engine;

    let creds = credentials::resolve().map_err(|_| {
        "Planning a demo with Cap AI needs a Cap Pro sign-in. Sign in to Cap Desktop or set CAP_API_KEY, or pass --local to plan without a model".to_string()
    })?;
    let frames_dir = project_path.join(WORK_DIR).join("planner-frames");
    let frames = write_frames(
        signals,
        clips,
        &frames_dir,
        PLANNER_FRAMES,
        Some(PLANNER_MAX_FRAMES),
    )?;
    let images = frames
        .iter()
        .map(|frame| {
            let bytes = std::fs::read(&frame.path)
                .map_err(|e| format!("read {}: {e}", frame.path.display()))?;
            Ok(json!({
                "moment": frame.moment,
                "when": frame.when,
                "jpegBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let body = json!({
        "goal": goal,
        "style": style.map(StyleArg::name),
        "signals": signals.brief(),
        "frames": images,
    });
    let response = reqwest::Client::new()
        .post(format!("{}/api/desktop/demos/plan", creds.server))
        .header("Authorization", format!("Bearer {}", creds.api_key))
        .timeout(std::time::Duration::from_secs(PLAN_TIMEOUT_SECS))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Could not reach Cap: {e}"))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| format!("Could not read Cap's answer: {e}"))?;
    if status == reqwest::StatusCode::PAYMENT_REQUIRED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(
            "Planning a demo with Cap AI is part of Cap Pro. Pass --local to plan without a model"
                .to_string(),
        );
    }
    if !status.is_success() {
        return Err(format!("Cap could not plan this demo ({status})"));
    }
    #[derive(Deserialize)]
    struct Planned {
        plan: BeatSheet,
    }
    serde_json::from_str::<Planned>(&text)
        .map(|planned| planned.plan)
        .map_err(|e| format!("Cap's plan could not be read: {e}"))
}

async fn plan_sheet(
    project_path: &Path,
    goal: Option<&str>,
    style: Option<StyleArg>,
    local: bool,
) -> Result<BeatSheet, String> {
    let (signals, clips) = signals_for(project_path)?;
    let mut sheet = if local {
        cap_director::heuristic::plan(&signals)
    } else {
        cloud_plan(project_path, &signals, &clips, goal, style).await?
    };
    if let Some(style) = style {
        sheet.look.style = style.style();
    }
    Ok(sheet)
}

async fn run_plan(args: PlanArgs) -> Result<(), String> {
    let sheet = plan_sheet(
        &args.project_path,
        args.goal.as_deref(),
        args.style,
        args.local,
    )
    .await?;
    match args.output {
        Some(path) => {
            let json = serde_json::to_string_pretty(&sheet).map_err(|e| e.to_string())?;
            std::fs::write(&path, json).map_err(|e| format!("write {}: {e}", path.display()))
        }
        None => write_json(&sheet),
    }
}

async fn run_auto(args: AutoArgs, format: OutputFormat) -> Result<(), String> {
    let sheet = plan_sheet(
        &args.project_path,
        args.goal.as_deref(),
        args.style,
        args.local,
    )
    .await?;
    let applied = apply_sheet(
        &args.project_path,
        &sheet,
        Extras {
            music: args.music.as_deref(),
            font: args.font,
            ..Default::default()
        },
    )?;
    print_applied(&applied, format)
}
