use std::{
    io::{Write, stdout},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};

use cap_export::{ExporterBase, ExporterBuilder, Mp4ExporterBase, make_cursor_only_project};
use cap_project::{ProjectConfiguration, RecordingMeta, RecordingMetaInner, XY};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use tracing::info;

mod studio_output;
pub(crate) use studio_output::ExportStage;
use studio_output::StudioOutput;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum ExportFormat {
    Mp4,
    Gif,
    Mov,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum QualityArg {
    Maximum,
    Social,
    Web,
    Potato,
}

impl From<QualityArg> for cap_export::mp4::ExportCompression {
    fn from(value: QualityArg) -> Self {
        match value {
            QualityArg::Maximum => Self::Maximum,
            QualityArg::Social => Self::Social,
            QualityArg::Web => Self::Web,
            QualityArg::Potato => Self::Potato,
        }
    }
}

#[derive(Args)]
#[command(long_about = "Render one or more '.cap' projects to video files.

Pass one project for a single export, or several to export them all in one run. With more than
one project the output must be a directory (--output, or a trailing directory argument), and
each project is written as '<project name>.<ext>'. Every positional is read as a project; a
trailing path that cannot be read as one is taken as the output location (as in
`cap export project.cap out.mp4`); with --output, every positional is a project.

NOTE: here --format selects the CONTAINER (mp4/gif/mov), NOT the output mode. For machine-readable
output pass --json (the global flag), which streams NDJSON progress + completion events to stdout.
The NDJSON uses PascalCase type tags and snake_case fields ({\"type\":\"Progress\",\"rendered_count\":N,
\"total_frames\":N} then {\"type\":\"Completed\",\"path\":\"...\"}); on failure a final
{\"type\":\"Error\",\"error\":\"...\"} is emitted. Batch runs also emit {\"type\":\"FileStarted\",...} and {\"type\":\"FileFailed\",...} per project plus a closing {\"type\":\"BatchCompleted\",...}.")]
pub struct Export {
    /// One or more '.cap' project directories (as produced by `cap record`)
    #[arg(required = true, num_args = 1..)]
    project_paths: Vec<PathBuf>,
    /// Output file for a single project, or directory for several
    #[arg(long, short = 'o')]
    output: Option<PathBuf>,
    /// Container to export: mp4, gif, or mov; defaults to the --output extension, else mp4. NOT the output mode — use --json for JSON
    #[arg(long, value_enum)]
    format: Option<ExportFormat>,
    /// Frames per second to render
    #[arg(long)]
    fps: Option<u32>,
    /// Output resolution as WIDTHxHEIGHT, e.g. 1920x1080
    #[arg(long)]
    resolution: Option<String>,
    /// Compression preset (mp4 only)
    #[arg(long, value_enum)]
    quality: Option<QualityArg>,
    /// Optimise for smaller files using CRF (mp4 only)
    #[arg(long)]
    optimize_filesize: bool,
    /// Full export settings as JSON, e.g. {"format":"Mp4","fps":60,"resolution_base":{"x":1920,"y":1080},"compression":"Maximum","custom_bpp":null} (mutually exclusive with the flags above)
    #[arg(long)]
    settings_json: Option<String>,
    #[command(flatten)]
    input: ExportInput,
    /// Stream newline-delimited JSON progress events to stdout ({"type":"Progress","rendered_count":N,"total_frames":N}; also emits a terminal {"type":"Error","error":"..."} on failure). Implied by --json
    #[arg(long)]
    progress_json: bool,
    /// Emit a final JSON completion event to stdout ({"type":"Completed","path":"..."}). Implied by --json
    #[arg(long)]
    completion_json: bool,
    /// Export the recorded tracks as separate files instead of one video: a comma-separated list of
    /// screen, camera, microphone, system-audio, or `all`. They follow the edited timeline and are
    /// written to the --output folder (default '<project>/output/tracks') as Screen.mp4, Camera.mp4,
    /// Microphone.wav and System audio.wav. Takes --fps (default 60); one project at a time
    #[arg(long, value_name = "TRACKS")]
    tracks: Option<String>,
}

#[derive(Args, Clone, Copy, Default)]
struct ExportInput {
    #[arg(
        long,
        help = "Enhance screen detail for this Studio export without changing the project"
    )]
    enhance_screen: bool,
    #[arg(
        long,
        help = "Decode source video with FFmpeg instead of the platform hardware decoder"
    )]
    force_ffmpeg_decoder: bool,
    #[arg(
        long,
        help = "Require a finished recording and skip all recording recovery and repair"
    )]
    no_recovery: bool,
}

#[derive(Default)]
pub struct ExportFlags {
    pub format: Option<ExportFormat>,
    pub fps: Option<u32>,
    pub resolution: Option<String>,
    pub quality: Option<QualityArg>,
    pub optimize_filesize: bool,
    pub force_ffmpeg_decoder: bool,
}

impl ExportFlags {
    fn is_set(&self) -> bool {
        self.format.is_some()
            || self.fps.is_some()
            || self.resolution.is_some()
            || self.quality.is_some()
            || self.optimize_filesize
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "format")]
pub enum CliExportSettings {
    #[serde(alias = "mp4")]
    Mp4(cap_export::mp4::Mp4ExportSettings),
    #[serde(alias = "gif")]
    Gif(cap_export::gif::GifExportSettings),
    #[serde(alias = "mov")]
    Mov(cap_export::mov::MovExportSettings),
}

impl CliExportSettings {
    async fn prepare(self, builder: ExporterBuilder) -> Result<PreparedExport, String> {
        match self {
            Self::Mp4(settings) => builder
                .build_for_mp4(Arc::new(AtomicBool::new(false)))
                .await
                .map(|base| PreparedExport::Mp4(settings, base)),
            Self::Gif(settings) => builder
                .build()
                .await
                .map(|base| PreparedExport::Gif(settings, base)),
            Self::Mov(settings) => builder
                .build()
                .await
                .map(|base| PreparedExport::Mov(settings, base)),
        }
        .map_err(|error| format!("Exporter build error: {error}"))
    }

    fn fps(&self) -> u32 {
        match self {
            Self::Mp4(settings) => settings.fps,
            Self::Gif(settings) => settings.fps,
            Self::Mov(settings) => settings.fps,
        }
    }

    fn resolution_base(&self) -> XY<u32> {
        match self {
            Self::Mp4(settings) => settings.resolution_base,
            Self::Gif(settings) => settings.resolution_base,
            Self::Mov(settings) => settings.resolution_base,
        }
    }

    fn force_ffmpeg_decoder(&self) -> bool {
        match self {
            Self::Mp4(settings) => settings.force_ffmpeg_decoder,
            Self::Gif(_) | Self::Mov(_) => false,
        }
    }

    fn cursor_only(&self) -> bool {
        match self {
            Self::Mov(settings) => settings.cursor_only,
            Self::Mp4(_) | Self::Gif(_) => false,
        }
    }

    fn extension(&self) -> &'static str {
        match self {
            Self::Mp4(_) => "mp4",
            Self::Gif(_) => "gif",
            Self::Mov(_) => "mov",
        }
    }
}

enum PreparedExport {
    Mp4(cap_export::mp4::Mp4ExportSettings, Mp4ExporterBase),
    Gif(cap_export::gif::GifExportSettings, ExporterBase),
    Mov(cap_export::mov::MovExportSettings, ExporterBase),
}

impl PreparedExport {
    fn total_frames(&self, fps: u32) -> u32 {
        match self {
            Self::Mp4(_, base) => base.total_frames(fps),
            Self::Gif(_, base) | Self::Mov(_, base) => base.total_frames(fps),
        }
    }

    async fn export(
        self,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        match self {
            Self::Mp4(settings, base) => settings.export_prepared(base, on_progress).await,
            Self::Gif(settings, base) => settings.export(base, on_progress).await,
            Self::Mov(settings, base) => settings.export(base, on_progress).await,
        }
        .map_err(|error| format!("Exporter error: {error}"))
    }
}

fn default_fps(format: ExportFormat) -> u32 {
    match format {
        ExportFormat::Mp4 | ExportFormat::Mov => 60,
        ExportFormat::Gif => 30,
    }
}

fn resource_dirs(executable: Option<&Path>, resources: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<_> = resources.into_iter().collect();
    if let Some(parent) = executable.and_then(Path::parent) {
        if parent.file_name().is_some_and(|name| name == "MacOS")
            && let Some(contents) = parent.parent()
        {
            dirs.push(contents.join("Resources"));
        }
        if parent.file_name().is_some_and(|name| name == "bin")
            && let Some(prefix) = parent.parent()
        {
            dirs.push(prefix.join("lib/Cap"));
            dirs.push(prefix.join("lib/cap"));
        }
        dirs.push(parent.join("resources"));
        dirs.push(parent.to_path_buf());
    }
    dirs
}

fn bundled_assets(subdir: &str) -> Vec<PathBuf> {
    let executable = std::env::current_exe().ok();
    #[cfg(not(windows))]
    let executable = executable.map(|path| path.canonicalize().unwrap_or(path));
    let mut roots = resource_dirs(
        executable.as_deref(),
        std::env::var_os("CAP_GPUI_RESOURCES_DIR").map(PathBuf::from),
    );
    if subdir == "backgrounds" {
        roots.push(PathBuf::from("/Applications/Cap.app/Contents/Resources"));
    }
    if let Some(apps) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        roots.push(apps.join("desktop-gpui"));
    }
    let mut dirs: Vec<_> = roots
        .into_iter()
        .map(|root| root.join("assets").join(subdir))
        .collect();
    if subdir == "backgrounds"
        && let Some(dir) = std::env::var_os("CAP_GPUI_WALLPAPERS_DIR")
    {
        dirs.insert(0, PathBuf::from(dir));
    }
    dirs.into_iter()
        .filter(|path| path.is_dir())
        .filter_map(|path| std::path::absolute(path).ok())
        .collect()
}

fn asset_files(directory: &Path, extension: &'static str) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(move |path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        })
}

pub(crate) fn music_tracks() -> Vec<PathBuf> {
    let mut tracks = std::collections::BTreeMap::new();
    for directory in bundled_assets("music") {
        for path in asset_files(&directory, "mp3") {
            if let Some(name) = path.file_name() {
                tracks.entry(name.to_owned()).or_insert(path);
            }
        }
    }
    tracks.into_values().collect()
}

pub(crate) fn wallpapers() -> Vec<PathBuf> {
    let Some(directory) = bundled_assets("backgrounds").into_iter().next() else {
        return Vec::new();
    };
    wallpaper_files(&directory)
}

fn wallpaper_files(directory: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .flat_map(|theme| asset_files(&theme.path(), "jpg"))
        .filter(|path| {
            path.file_stem()
                .is_some_and(|stem| !stem.to_string_lossy().ends_with("-thumbnail"))
        })
        .collect();
    paths.sort();
    paths
}

pub(crate) fn studio_render_config(meta: &RecordingMeta) -> Result<ProjectConfiguration, String> {
    meta.try_project_config_read_only()
        .map_err(|error| format!("Failed to read project config: {error}"))
}

pub(crate) fn parse_resolution(value: &str) -> Result<XY<u32>, String> {
    let (w, h) = value
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("Invalid resolution '{value}', expected WIDTHxHEIGHT"))?;
    let width: u32 = w
        .trim()
        .parse()
        .map_err(|_| format!("Invalid resolution width in '{value}'"))?;
    let height: u32 = h
        .trim()
        .parse()
        .map_err(|_| format!("Invalid resolution height in '{value}'"))?;
    if width == 0 || height == 0 {
        return Err(format!("Resolution '{value}' must be greater than zero"));
    }
    Ok(XY::new(width, height))
}

fn settings_from_json(json: &str) -> Result<CliExportSettings, String> {
    let settings: CliExportSettings =
        serde_json::from_str(json).map_err(|e| format!("Invalid export settings JSON: {e}"))?;
    if settings.fps() == 0 {
        return Err("--settings-json fps must be greater than zero".to_string());
    }
    let resolution = settings.resolution_base();
    if resolution.x == 0 || resolution.y == 0 {
        return Err("--settings-json resolution_base must be greater than zero".to_string());
    }
    Ok(settings)
}

pub fn settings_from_flags(flags: &ExportFlags) -> Result<CliExportSettings, String> {
    let format = flags.format.unwrap_or(ExportFormat::Mp4);
    let fps = flags.fps.unwrap_or_else(|| default_fps(format));
    if fps == 0 {
        return Err("--fps must be greater than zero".to_string());
    }
    let resolution_base = match &flags.resolution {
        Some(value) => parse_resolution(value)?,
        None => XY::new(1920, 1080),
    };

    match format {
        ExportFormat::Mp4 => Ok(CliExportSettings::Mp4(cap_export::mp4::Mp4ExportSettings {
            fps,
            resolution_base,
            compression: flags
                .quality
                .map(Into::into)
                .unwrap_or(cap_export::mp4::ExportCompression::Maximum),
            custom_bpp: None,
            force_ffmpeg_decoder: flags.force_ffmpeg_decoder,
            optimize_filesize: flags.optimize_filesize,
        })),
        ExportFormat::Gif => {
            if flags.quality.is_some() {
                return Err(
                    "--quality is only supported for --format mp4; use --settings-json for GIF quality"
                        .to_string(),
                );
            }
            if flags.optimize_filesize {
                return Err("--optimize-filesize is only supported for --format mp4".to_string());
            }
            Ok(CliExportSettings::Gif(cap_export::gif::GifExportSettings {
                fps,
                resolution_base,
                quality: None,
            }))
        }
        ExportFormat::Mov => {
            if flags.quality.is_some() {
                return Err("--quality is only supported for --format mp4".to_string());
            }
            if flags.optimize_filesize {
                return Err("--optimize-filesize is only supported for --format mp4".to_string());
            }
            Ok(CliExportSettings::Mov(cap_export::mov::MovExportSettings {
                fps,
                resolution_base,
                cursor_only: false,
            }))
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum ExportProgressMessage<'a> {
    Progress {
        rendered_count: u32,
        total_frames: u32,
    },
    Completed {
        path: &'a std::path::Path,
        #[serde(skip_serializing_if = "Option::is_none")]
        warning: Option<&'a str>,
    },
    FileStarted {
        path: &'a std::path::Path,
        index: u32,
        total: u32,
    },
    FileFailed {
        path: &'a std::path::Path,
        error: &'a str,
    },
    BatchCompleted {
        succeeded: u32,
        failed: u32,
    },
    // Field is named `error` (not `message`) so a single `"error" in obj` predicate detects failure
    // across every JSON-emitting command. The desktop sidecar only parses Progress/Completed, so the
    // PascalCase `type` tag stays for back-compat while this terminal field is free to standardize.
    Error {
        error: &'a str,
    },
}

/// Distinguishes a project argument from a trailing output path.
fn looks_like_project(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("cap"))
    {
        return true;
    }
    path.join("recording-meta.json").is_file()
}

/// Positionals are projects, except that a trailing path that cannot be read as one is the
/// output location. With --output present every positional is a project, so a mistyped or
/// missing project still reaches the per-file failure path.
fn split_projects_and_output(
    mut paths: Vec<PathBuf>,
    flag_output: Option<PathBuf>,
) -> Result<(Vec<PathBuf>, Option<PathBuf>), String> {
    if let Some(output) = flag_output {
        return Ok((paths, Some(output)));
    }

    let trailing_output =
        paths.len() >= 2 && paths.last().is_some_and(|path| !looks_like_project(path));
    let output = if trailing_output { paths.pop() } else { None };
    Ok((paths, output))
}

fn batch_output_name(project: &Path, extension: &str) -> String {
    let name = project
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("export");
    let stem = match project.extension() {
        Some(ext) if ext.eq_ignore_ascii_case("cap") => project
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .unwrap_or(name),
        _ => name,
    };
    format!("{stem}.{extension}")
}

fn plan_batch_outputs(
    projects: Vec<PathBuf>,
    dir: &Path,
    extension: &str,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let mut planned = Vec::with_capacity(projects.len());
    let mut claimed = std::collections::HashMap::new();
    for project in projects {
        let name = batch_output_name(&project, extension);
        if let Some(previous) = claimed.insert(name.to_lowercase(), project.clone()) {
            return Err(format!(
                "Two projects would both export to '{name}' ({} and {}); rename one of them or export it separately",
                previous.display(),
                project.display()
            ));
        }
        planned.push((project, dir.join(name)));
    }
    Ok(planned)
}

fn names_directory(output: &Path) -> bool {
    output.is_dir()
        || output
            .as_os_str()
            .to_string_lossy()
            .ends_with(std::path::is_separator)
}

fn format_from_output(output: &Path) -> Option<ExportFormat> {
    if names_directory(output) {
        return None;
    }
    let extension = output.extension()?.to_str()?;
    ExportFormat::value_variants()
        .iter()
        .copied()
        .find(|format| {
            format
                .to_possible_value()
                .is_some_and(|value| value.get_name().eq_ignore_ascii_case(extension))
        })
}

impl Export {
    fn resolve_settings(&self, output: Option<&Path>) -> Result<CliExportSettings, String> {
        let mut flags = ExportFlags {
            format: self.format,
            fps: self.fps,
            resolution: self.resolution.clone(),
            quality: self.quality,
            optimize_filesize: self.optimize_filesize,
            force_ffmpeg_decoder: self.input.force_ffmpeg_decoder,
        };

        match &self.settings_json {
            Some(json) => {
                if flags.is_set() {
                    return Err(
                        "--settings-json cannot be combined with --format/--fps/--resolution/--quality/--optimize-filesize"
                            .to_string(),
                    );
                }
                settings_from_json(json)
            }
            None => {
                flags.format = flags.format.or_else(|| output.and_then(format_from_output));
                settings_from_flags(&flags)
            }
        }
    }

    pub async fn run(self, json: bool) -> Result<(), String> {
        // The global --json flag is the agent-facing way to ask for machine-readable output; it
        // implies both NDJSON streams so export matches the rest of the CLI's --json convention.
        // --progress-json / --completion-json remain for the desktop sidecar, which passes them.
        let progress_json = self.progress_json || json;
        let completion_json = self.completion_json || json;
        let stdout = Arc::new(Mutex::new(stdout()));

        match self
            .run_inner(progress_json, completion_json, &stdout)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                // Without this an agent streaming the NDJSON feed sees the stream stop with no
                // terminal marker; mirror record's Error event so failures stay machine-readable.
                if progress_json || completion_json {
                    let _ = emit_export_message(
                        &stdout,
                        &ExportProgressMessage::Error { error: &error },
                    );
                }
                Err(error)
            }
        }
    }

    async fn run_inner(
        self,
        progress_json: bool,
        completion_json: bool,
        stdout: &Arc<Mutex<std::io::Stdout>>,
    ) -> Result<(), String> {
        if let Some(tracks) = self.tracks.clone() {
            return self
                .run_tracks(&tracks, progress_json, completion_json, stdout)
                .await;
        }
        let (projects, output) =
            split_projects_and_output(self.project_paths.clone(), self.output.clone())?;
        let format_hint = output.as_deref().filter(|_| projects.len() == 1);
        let settings = self.resolve_settings(format_hint)?;

        if projects.len() == 1 {
            return Self::export_project(
                &projects[0],
                output,
                settings,
                self.input,
                progress_json,
                completion_json,
                stdout,
            )
            .await;
        }

        let dir = output.ok_or_else(|| {
            format!(
                "Exporting {} projects needs an output directory: pass --output <DIR>, or a trailing directory",
                projects.len()
            )
        })?;
        if dir.exists() && !dir.is_dir() {
            return Err(format!(
                "--output {} is a file; exporting several projects needs a directory",
                dir.display()
            ));
        }
        std::fs::create_dir_all(&dir).map_err(|error| {
            format!(
                "Failed to create output directory {}: {error}",
                dir.display()
            )
        })?;

        let planned = plan_batch_outputs(projects, &dir, settings.extension())?;
        let total = planned.len();
        let mut succeeded = 0u32;
        let mut failed = 0u32;
        let mut first_error: Option<String> = None;

        for (index, (project, destination)) in planned.iter().enumerate() {
            if progress_json || completion_json {
                emit_export_message(
                    stdout,
                    &ExportProgressMessage::FileStarted {
                        path: project,
                        index: index as u32 + 1,
                        total: total as u32,
                    },
                )?;
            } else {
                println!("Exporting {}/{}: {}", index + 1, total, project.display());
            }

            match Self::export_project(
                project,
                Some(destination.clone()),
                settings,
                self.input,
                progress_json,
                completion_json,
                stdout,
            )
            .await
            {
                Ok(()) => succeeded += 1,
                Err(error) => {
                    failed += 1;
                    if progress_json || completion_json {
                        emit_export_message(
                            stdout,
                            &ExportProgressMessage::FileFailed {
                                path: project,
                                error: &error,
                            },
                        )?;
                    } else {
                        eprintln!("Failed to export {}: {error}", project.display());
                    }
                    first_error.get_or_insert(error);
                }
            }
        }

        if progress_json || completion_json {
            emit_export_message(
                stdout,
                &ExportProgressMessage::BatchCompleted { succeeded, failed },
            )?;
        } else if failed > 0 {
            println!("Exported {succeeded} of {total} projects ({failed} failed).");
        } else {
            println!("Exported {succeeded} of {total} projects.");
        }

        if failed > 0 {
            return Err(match first_error {
                Some(first) => format!("{failed} of {total} exports failed; first error: {first}"),
                None => format!("{failed} of {total} exports failed"),
            });
        }

        Ok(())
    }

    async fn export_project(
        project_path: &Path,
        output: Option<PathBuf>,
        settings: CliExportSettings,
        input: ExportInput,
        progress_json: bool,
        completion_json: bool,
        stdout: &Arc<Mutex<std::io::Stdout>>,
    ) -> Result<(), String> {
        if !input.no_recovery {
            ensure_remuxed(project_path.to_path_buf()).await?;
        }
        let meta = RecordingMeta::load_for_project(project_path)
            .map_err(|e| format!("Failed to load recording meta: {e}"))?;

        if input.no_recovery
            && meta.studio_meta().is_some_and(|studio| {
                !matches!(
                    studio.status(),
                    cap_project::StudioRecordingStatus::Complete
                )
            })
        {
            return Err("Finish or recover the Studio recording before exporting".into());
        }
        if matches!(&meta.inner, RecordingMetaInner::Instant(_)) {
            if input.enhance_screen {
                return Err("--enhance-screen requires a Studio project".into());
            }
            return export_instant_project(
                project_path.to_path_buf(),
                output,
                &settings,
                input.no_recovery,
                progress_json,
                completion_json,
                stdout,
            )
            .await;
        }

        let force_ffmpeg_decoder = input.force_ffmpeg_decoder || settings.force_ffmpeg_decoder();
        let config = if input.no_recovery {
            studio_render_config(&meta)?
        } else {
            export_project_config(project_path, &meta)
        };
        let output = StudioOutput::new(&meta, &config, output, settings.extension())?;
        let config = if settings.cursor_only() {
            make_cursor_only_project(config)
        } else {
            config
        };
        let builder = output
            .builder(project_path.to_path_buf())?
            .with_config(config)
            .with_screen_enhancement(input.enhance_screen)
            .with_force_ffmpeg_decoder(force_ffmpeg_decoder);

        let exporter = settings.prepare(builder).await?;
        let total_frames = exporter.total_frames(settings.fps());

        if progress_json {
            emit_export_message(
                stdout,
                &ExportProgressMessage::Progress {
                    rendered_count: 0,
                    total_frames,
                },
            )?;
        }

        let rendered = Arc::new(AtomicU32::new(0));
        let progress_stdout = Arc::clone(stdout);
        let progress_rendered = Arc::clone(&rendered);
        let on_progress = move |frame_index: u32| {
            let count = (frame_index + 1).min(total_frames);
            progress_rendered.store(count, Ordering::Relaxed);
            if progress_json {
                // Progress I/O must never cancel the render. Every exporter treats a `false`
                // return as cancellation, so a transient stdout failure (closed pipe, poisoned
                // lock) is swallowed here rather than aborting the export.
                let _ = emit_export_message(
                    &progress_stdout,
                    &ExportProgressMessage::Progress {
                        rendered_count: count,
                        total_frames,
                    },
                );
            }
            true
        };

        let staged = exporter.export(on_progress).await?;
        let output_path = output.publish(staged, rendered.load(Ordering::Relaxed), total_frames)?;

        if progress_json || completion_json {
            emit_export_message(
                stdout,
                &ExportProgressMessage::Completed {
                    path: &output_path,
                    warning: None,
                },
            )?;
        } else {
            // Default callers pass no JSON flag; the resolved path is otherwise invisible (the
            // tracing log below is gated behind --log-level), so emit it to stdout unconditionally.
            println!("Exported video to {}", output_path.display());
        }

        info!("Exported video to '{}'", output_path.display());

        Ok(())
    }
}

impl Export {
    fn tracks_conflicts(&self) -> Option<&'static str> {
        if self.input.no_recovery {
            Some("--no-recovery")
        } else if self.input.enhance_screen {
            Some("--enhance-screen")
        } else if self.settings_json.is_some() {
            Some("--settings-json")
        } else if self.format.is_some() {
            Some("--format")
        } else if self.resolution.is_some() {
            Some("--resolution")
        } else if self.quality.is_some() {
            Some("--quality")
        } else if self.optimize_filesize {
            Some("--optimize-filesize")
        } else {
            None
        }
    }

    async fn run_tracks(
        self,
        tracks: &str,
        progress_json: bool,
        completion_json: bool,
        stdout: &Arc<Mutex<std::io::Stdout>>,
    ) -> Result<(), String> {
        if let Some(flag) = self.tracks_conflicts() {
            return Err(format!(
                "--tracks cannot be combined with {flag}; tracks keep their recorded size and only take --fps"
            ));
        }
        let fps = self.fps.unwrap_or_else(|| default_fps(ExportFormat::Mp4));
        if fps == 0 {
            return Err("--fps must be greater than zero".to_string());
        }
        let (projects, output) = split_projects_and_output(self.project_paths, self.output)?;
        let [project_path] = projects.as_slice() else {
            return Err("--tracks exports one project at a time".to_string());
        };

        ensure_remuxed(project_path.clone()).await?;
        let meta = RecordingMeta::load_for_project(project_path)
            .map_err(|e| format!("Failed to load recording meta: {e}"))?;
        let Some(studio) = meta.studio_meta() else {
            return Err(cap_export::tracks::TrackExportError::NotStudio.to_string());
        };
        let selection = parse_tracks(tracks, || {
            let recordings = cap_rendering::ProjectRecordingsMeta::new(&meta.project_path, studio)?;
            Ok(cap_export::tracks::available_tracks(
                &recordings,
                &meta.project_config(),
            ))
        })?;
        let output = output.unwrap_or_else(|| project_path.join("output").join("tracks"));

        let total = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicU64::new(0));
        let progress_stdout = Arc::clone(stdout);
        let progress_done = Arc::clone(&done);
        let progress_total = Arc::clone(&total);
        let files = cap_export::tracks::export_tracks(
            project_path.clone(),
            None,
            cap_export::tracks::TrackExportSettings {
                tracks: selection,
                fps,
                force_ffmpeg_decoder: self.input.force_ffmpeg_decoder,
            },
            output.clone(),
            Arc::new(AtomicBool::new(false)),
            move |progress| {
                progress_done.store(progress.done, Ordering::Relaxed);
                progress_total.store(progress.total, Ordering::Relaxed);
                if progress_json {
                    let _ = emit_export_message(
                        &progress_stdout,
                        &ExportProgressMessage::Progress {
                            rendered_count: progress.done.min(u64::from(u32::MAX)) as u32,
                            total_frames: progress.total.min(u64::from(u32::MAX)) as u32,
                        },
                    );
                }
            },
        )
        .await
        .map_err(|error| error.to_string())?;

        if progress_json || completion_json {
            emit_export_message(
                stdout,
                &ExportProgressMessage::Completed {
                    path: &output,
                    warning: None,
                },
            )?;
        } else {
            println!("Exported {} tracks to {}", files.len(), output.display());
            for file in &files {
                if let Some(name) = file.file_name() {
                    println!("  {}", name.to_string_lossy());
                }
            }
        }
        info!(
            "Exported {} tracks to '{}' ({}/{} steps)",
            files.len(),
            output.display(),
            done.load(Ordering::Relaxed),
            total.load(Ordering::Relaxed)
        );
        Ok(())
    }
}

/// `all`, or a comma-separated list of track names, in a stable order.
fn parse_tracks(
    value: &str,
    available: impl FnOnce() -> Result<Vec<cap_export::tracks::TrackKind>, String>,
) -> Result<Vec<cap_export::tracks::TrackKind>, String> {
    use cap_export::tracks::TrackKind;
    let names = value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    if names.is_empty() {
        return Err(
            "--tracks needs at least one of screen, camera, microphone, system-audio, or all"
                .to_string(),
        );
    }
    if names.iter().any(|name| name.eq_ignore_ascii_case("all")) {
        if names.len() > 1 {
            return Err("--tracks all cannot be combined with other track names".to_string());
        }
        return available();
    }
    let mut tracks = names
        .iter()
        .map(|name| {
            TrackKind::from_slug(name).ok_or_else(|| {
                format!(
                    "Unknown track '{name}'; use screen, camera, microphone, system-audio, or all"
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    tracks.sort();
    tracks.dedup();
    Ok(tracks)
}

const RECOVERY_REFUSED: &str = "Cannot export this failed recording because recovery may change the saved timeline. Keep the original project and recover a copy.";

fn recovery_config(path: &Path) -> Result<Option<serde_json::Value>, String> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(metadata) if metadata.is_file() => {}
        _ => return Err(RECOVERY_REFUSED.into()),
    }
    // ProjectConfiguration::load may migrate the original in place, even on failure.
    let bytes = std::fs::read(path).map_err(|_| RECOVERY_REFUSED)?;
    let config: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| RECOVERY_REFUSED)?;
    if !config.is_object() {
        return Err(RECOVERY_REFUSED.into());
    }
    let parsed: ProjectConfiguration =
        serde_json::from_slice(&bytes).map_err(|_| RECOVERY_REFUSED)?;
    parsed.validate().map_err(|_| RECOVERY_REFUSED)?;
    Ok(Some(config))
}

fn check_recovery_timeline(meta: &RecordingMeta) -> Result<(), String> {
    let project = &meta.project_path;
    let config = recovery_config(&project.join("project-config.json"))?;

    // Inspection can roll back an interrupted publication, replacing the saved
    // config or changing Failed to NeedsRemux before the next export attempt.
    for entry in std::fs::read_dir(project).map_err(|_| RECOVERY_REFUSED)? {
        let entry = entry.map_err(|_| RECOVERY_REFUSED)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".recovery-publication.json" {
            return Err(RECOVERY_REFUSED.into());
        }
        if name.starts_with(".recovery-")
            && entry
                .path()
                .join("original-segments")
                .try_exists()
                .map_err(|_| RECOVERY_REFUSED)?
            && (config.is_some()
                || recovery_config(&entry.path().join("original-project-config.json"))?.is_some())
        {
            return Err(RECOVERY_REFUSED.into());
        }
    }

    let Some(timeline) = config
        .as_ref()
        .and_then(|config| config.get("timeline"))
        .filter(|value| !value.is_null())
    else {
        return Ok(());
    };
    let Some(cap_project::StudioRecordingMeta::MultipleSegments { inner }) = meta.studio_meta()
    else {
        return Err(RECOVERY_REFUSED.into());
    };
    let tracks = timeline.as_object().ok_or(RECOVERY_REFUSED)?;
    let clips = timeline["segments"].as_array().ok_or(RECOVERY_REFUSED)?;
    if inner.audio_only
        || clips.is_empty()
        || clips.len() != inner.segments.len()
        || tracks
            .iter()
            .any(|(key, value)| key != "segments" && !value.as_array().is_some_and(Vec::is_empty))
    {
        return Err(RECOVERY_REFUSED.into());
    }

    let segments = project.join("content/segments");
    let mut count = 0;
    for entry in std::fs::read_dir(&segments).map_err(|_| RECOVERY_REFUSED)? {
        let kind = entry
            .and_then(|entry| entry.file_type())
            .map_err(|_| RECOVERY_REFUSED)?;
        if kind.is_dir() {
            count += 1;
        }
    }
    if count != clips.len() {
        return Err(RECOVERY_REFUSED.into());
    }
    for (index, (clip, segment)) in clips.iter().zip(&inner.segments).enumerate() {
        let fields = clip.as_object().ok_or(RECOVERY_REFUSED)?;
        let end = clip["end"].as_f64().ok_or(RECOVERY_REFUSED)?;
        if fields.iter().any(|(key, value)| {
            !matches!(
                key.as_str(),
                "recordingSegment" | "start" | "end" | "timescale"
            ) && !value.is_null()
        }) || fields
            .get("recordingSegment")
            .map_or(Some(0), serde_json::Value::as_u64)
            != Some(index as u64)
            || clip["start"].as_f64() != Some(0.0)
            || clip["timescale"].as_f64() != Some(1.0)
        {
            return Err(RECOVERY_REFUSED.into());
        }

        // A remux or a regenerated audio-only placeholder can change the span.
        // Only a matching progressive display proves where recovery will end.
        let folder = segments.join(format!("segment-{index}"));
        let display = folder.join("display.mp4");
        if display != meta.path(&segment.display.path)
            || !display
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_file())
            || folder
                .join("display")
                .try_exists()
                .map_err(|_| RECOVERY_REFUSED)?
        {
            return Err(RECOVERY_REFUSED.into());
        }
        let duration = cap_enc_ffmpeg::remux::get_media_duration(&display)
            .ok_or(RECOVERY_REFUSED)?
            .as_secs_f64();
        // A recorder can include one nominal frame beyond the last timestamp.
        // Never extend a shorter saved clip, even by part of a frame.
        if end < duration
            || end > duration + 1.0 / f64::from(segment.display.fps.max(1)) + 1e-6
            || cap_enc_ffmpeg::remux::probe_video_seek_points(&display, 8).is_err()
        {
            return Err(RECOVERY_REFUSED.into());
        }
    }
    Ok(())
}

async fn ensure_remuxed(project_path: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let meta = RecordingMeta::load_for_project(&project_path);
        if matches!(
            meta.as_ref().map(|meta| &meta.inner),
            Ok(RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::Failed { .. }
            ))
        ) {
            return Ok(false);
        }
        let _ownership = if let Ok(meta) = meta
            && let Some(lock) = crate::project::lock_failed_studio(&meta)?
        {
            check_recovery_timeline(&meta)?;
            crate::record::salvage_failed_studio(&project_path)?;
            Some(lock)
        } else {
            None
        };
        cap_recording::recovery::RecoveryManager::remux_if_needed(&project_path)
            .map_err(|e| format!("Failed to remux recording before export: {e}"))
    })
    .await
    .map_err(|e| format!("recording remux task failed: {e}"))??;

    Ok(())
}

async fn prepare_instant_output(project_path: PathBuf) -> Result<PathBuf, String> {
    tokio::task::spawn_blocking(move || {
        if let Some(output) = completed_instant_output(&project_path)? {
            return Ok(output);
        }
        let ownership = cap_recording::upload_resume::UploadLock::acquire(&project_path).map_err(
            |error| {
                format!(
                    "Instant output needs repair, but upload ownership is unavailable: {error}; local recording retained"
                )
            },
        )?;
        let project_path = ownership.project_path();
        if let Some(output) = completed_instant_output(project_path)? {
            return Ok(output);
        }
        use cap_recording::recovery::RecoveryManager;
        let display = project_path.join("content/display");
        let audio = project_path.join("content/audio");
        let output = project_path.join("content/output.mp4");
        let meta = RecordingMeta::load_for_project(project_path).map_err(|error| error.to_string())?;
        match meta.inner {
            RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed { error }) => {
                RecoveryManager::salvage_instant_output(&display, &audio, &output, &error)
            }
            _ => RecoveryManager::finalize_instant_output(&display, &audio, &output),
        }
        .map_err(|error| format!("Failed to finalize instant recording before export: {error}"))
    })
    .await
    .map_err(|error| format!("instant export finalize task failed: {error}"))?
}

fn completed_instant_output(project_path: &Path) -> Result<Option<PathBuf>, String> {
    for path in [project_path.to_path_buf(), project_path.join("content")] {
        if let Some(metadata) = instant_input_metadata(&path)?
            && !metadata.is_dir()
        {
            return Err("Invalid Instant recording directory; local recording retained".into());
        }
    }
    let meta = RecordingMeta::load_for_project(project_path)
        .map_err(|error| format!("Failed to load Instant recording metadata: {error}"))?;
    cap_recording::instant_video::ensure_finished(&project_path.join("content"))?;
    let warning = instant_copy_warning(project_path).map_err(|error| error.to_string())?;
    let failed = matches!(
        &meta.inner,
        RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed { .. })
    );
    let reported_audio_loss = matches!(
        &meta.inner,
        RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed { error })
            if error == cap_recording::instant_audio::INCOMPLETE_MESSAGE
                || error == "Audio and video are incomplete. The recording was saved locally only."
    );
    let (mut required_audio, local_salvage) = match meta.inner {
        RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Complete {
            sample_rate,
            ..
        }) => (sample_rate.is_some(), warning.is_some()),
        RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed { error })
            if crate::instant_integrity::known_error(&error) && warning.is_some() =>
        {
            (false, true)
        }
        _ => return Ok(None),
    };
    for (name, field) in [
        ("tauri-upload.json", "required_audio"),
        ("instant-upload.json", "requested_audio"),
    ] {
        let path = project_path.join(name);
        if let Some(metadata) = instant_input_metadata(&path)? {
            if !metadata.is_file() || metadata.len() > 65536 {
                return Err("Invalid Instant upload intent; local recording retained".into());
            }
            let intent: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).map_err(|error| error.to_string())?)
                    .map_err(|error| format!("Invalid Instant upload intent: {error}"))?;
            if let Some(value) = intent.get(field).filter(|value| !value.is_null()) {
                required_audio |= value
                    .as_bool()
                    .ok_or("Invalid Instant audio intent; local recording retained")?;
            }
        }
    }
    let audio_dir = project_path.join("content/audio");
    let audio_metadata = instant_input_metadata(&audio_dir)?;
    let has_audio_directory = audio_metadata.is_some();
    if failed && has_audio_directory {
        required_audio = true;
    } else if reported_audio_loss {
        required_audio = false;
    }
    let mut has_audio_sources = false;
    if let Some(metadata) = audio_metadata {
        if !metadata.is_dir() {
            return Err("Invalid Instant audio directory; local recording retained".into());
        }
        for entry in std::fs::read_dir(audio_dir).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let is_audio_media = path.extension().is_some_and(|extension| {
                ["m4s", "mp4", "ogg", "aac", "wav", "webm", "m4a"]
                    .iter()
                    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
            });
            if let Some(metadata) = instant_input_metadata(&path)?
                && is_audio_media
                && metadata.is_file()
                && metadata.len() > 0
            {
                required_audio = true;
                has_audio_sources = true;
            }
        }
    }
    let output = project_path.join("content/output.mp4");
    if !local_salvage
        && !required_audio
        && !has_audio_directory
        && instant_input_metadata(&output)?
            .is_some_and(|metadata| metadata.is_file() && metadata.len() > 0)
    {
        return Ok(Some(output));
    }
    match cap_recording::recovery::RecoveryManager::validate_instant_output(
        project_path,
        required_audio,
    ) {
        Ok(output) => Ok(Some(output)),
        Err(error) if required_audio && !has_audio_sources => Err(format!(
            "Instant output failed validation and required audio cannot be repaired: {error}; local recording retained"
        )),
        Err(_) => Ok(None),
    }
}

pub(crate) fn instant_input_metadata(path: &Path) -> Result<Option<std::fs::Metadata>, String> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("Instant input is a reparse point; local recording retained".into());
        }
    }
    if metadata.file_type().is_symlink() {
        return Err("Instant input is a symbolic link; local recording retained".into());
    }
    Ok(Some(metadata))
}

fn instant_export_settings_supported(settings: &CliExportSettings) -> bool {
    match settings {
        CliExportSettings::Mp4(settings) => {
            settings.fps == 60
                && settings.resolution_base == XY::new(1920, 1080)
                && matches!(
                    settings.compression,
                    cap_export::mp4::ExportCompression::Maximum
                )
                && settings.custom_bpp.is_none()
                && !settings.optimize_filesize
        }
        CliExportSettings::Gif(_) | CliExportSettings::Mov(_) => false,
    }
}

fn validate_instant_output_path(path: &Path) -> Result<(), String> {
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| !extension.eq_ignore_ascii_case("mp4"))
    {
        return Err("Instant recordings can only be exported as mp4 files".to_string());
    }

    Ok(())
}

fn copy_instant_output(source_path: &Path, output_path: PathBuf) -> Result<PathBuf, String> {
    validate_instant_output_path(&output_path)?;
    if ExportStage::copy_from_worker(source_path, &output_path).map_err(|e| e.to_string())? {
        return Ok(output_path);
    }

    if source_path == output_path.as_path() {
        return Ok(output_path);
    }

    if output_path.exists()
        && crate::file_identity::is_same_file(source_path, &output_path)
            .map_err(|e| format!("Failed to compare source and destination: {e}"))?
    {
        return Ok(output_path);
    }

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Failed to create output directory {}: {e}",
                parent.display()
            )
        })?;
    }

    std::fs::copy(source_path, &output_path).map_err(|e| {
        format!(
            "Failed to copy instant recording from {} to {}: {e}",
            source_path.display(),
            output_path.display()
        )
    })?;

    Ok(output_path)
}

fn instant_copy_warning(project: &Path) -> std::io::Result<Option<&'static str>> {
    Ok(crate::instant_integrity::merge_warnings(
        crate::instant_integrity::saved_warning(project)?,
        crate::instant_integrity::warning(project)?,
    ))
}

pub(crate) fn copied_instant_warning<'a>(
    project: &Path,
    previous: Option<&'a str>,
) -> Option<&'a str> {
    let content = project.join("content");
    if [project, content.as_path()]
        .into_iter()
        .all(|path| matches!(instant_input_metadata(path), Ok(Some(metadata)) if metadata.is_dir()))
        && let Ok(current) = instant_copy_warning(project)
    {
        return crate::instant_integrity::merge_warnings(previous, current);
    }
    Some("The recording was copied, but its audio and video could not be verified.")
}

async fn export_instant_project(
    project_path: PathBuf,
    output: Option<PathBuf>,
    settings: &CliExportSettings,
    no_recovery: bool,
    progress_json: bool,
    completion_json: bool,
    stdout: &Arc<Mutex<std::io::Stdout>>,
) -> Result<(), String> {
    if !instant_export_settings_supported(settings) {
        return Err(
            "Instant recordings are already finalized MP4 files; export supports copying them to an mp4 output path"
                .to_string(),
        );
    }

    let recording = project_path.clone();
    let before = instant_copy_warning(&recording).map_err(|error| error.to_string())?;
    if let Some(message) = before {
        eprintln!("Warning: {message}");
    }
    let source_path = if no_recovery {
        tokio::task::spawn_blocking(move || completed_instant_output(&project_path))
            .await
            .map_err(|error| error.to_string())??
            .ok_or("Finish or recover the Instant recording before exporting")?
    } else {
        prepare_instant_output(project_path).await?
    };
    let output_path = output.unwrap_or_else(|| source_path.clone());

    if progress_json {
        emit_export_message(
            stdout,
            &ExportProgressMessage::Progress {
                rendered_count: 0,
                total_frames: 1,
            },
        )?;
    }

    cap_recording::instant_video::ensure_finished(&recording.join("content"))?;
    let output_path = copy_instant_output(&source_path, output_path)?;
    cap_recording::instant_video::ensure_finished(&recording.join("content"))?;
    let warning = copied_instant_warning(&recording, before);
    if warning != before
        && let Some(message) = warning
    {
        eprintln!("Warning: {message}");
    }

    if progress_json {
        emit_export_message(
            stdout,
            &ExportProgressMessage::Progress {
                rendered_count: 1,
                total_frames: 1,
            },
        )?;
    }

    if progress_json || completion_json {
        emit_export_message(
            stdout,
            &ExportProgressMessage::Completed {
                path: &output_path,
                warning,
            },
        )?;
    } else {
        println!("Exported video to {}", output_path.display());
    }

    info!("Exported instant video to '{}'", output_path.display());

    Ok(())
}

// A missing or unreadable project-config.json exports with the same default
// the editor and `cap project inspect` fall back to (#4453). A readable one is
// passed through exactly as the exporter would load it itself.
fn export_project_config(project_path: &Path, meta: &RecordingMeta) -> ProjectConfiguration {
    match ProjectConfiguration::load(project_path) {
        Ok(config) => config,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "Could not read project-config.json in {} ({error}); exporting with default settings.",
                    project_path.display()
                );
            }
            meta.project_config()
        }
    }
}

/// Render a project to its default output path with default settings (mp4, 1080p60, Maximum). Used by
/// `cap upload --export` to glue record -> export -> upload into one step.
pub async fn export_project_default(project_path: PathBuf) -> Result<PathBuf, String> {
    let settings = settings_from_flags(&ExportFlags::default())?;
    ensure_remuxed(project_path.clone()).await?;
    let meta = RecordingMeta::load_for_project(&project_path)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    if matches!(&meta.inner, RecordingMetaInner::Instant(_)) {
        return prepare_instant_output(project_path).await;
    }

    let config = export_project_config(&project_path, &meta);
    let output = StudioOutput::new(&meta, &config, None, settings.extension())?;
    let exporter = settings
        .prepare(
            output
                .builder(project_path)?
                .with_config(config)
                .with_force_ffmpeg_decoder(settings.force_ffmpeg_decoder()),
        )
        .await?;

    let total_frames = exporter.total_frames(settings.fps());
    let rendered = Arc::new(AtomicU32::new(0));
    let progress_rendered = Arc::clone(&rendered);
    let on_progress = move |frame_index: u32| {
        progress_rendered.store((frame_index + 1).min(total_frames), Ordering::Relaxed);
        true
    };

    let staged = exporter.export(on_progress).await?;
    output.publish(staged, rendered.load(Ordering::Relaxed), total_frames)
}

#[derive(Args)]
pub struct ExportPreview {
    project_path: PathBuf,
    #[arg(long)]
    frame_time: f64,
    #[arg(long)]
    settings_json: String,
    #[arg(long)]
    force_ffmpeg_decoder: bool,
}

impl ExportPreview {
    pub async fn run(self) -> Result<(), String> {
        match self.run_inner().await {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = crate::write_json(&serde_json::json!({ "error": error }));
                Err(error)
            }
        }
    }

    async fn run_inner(self) -> Result<(), String> {
        let settings =
            serde_json::from_str::<cap_export::preview::ExportPreviewSettings>(&self.settings_json)
                .map_err(|e| format!("Invalid preview settings JSON: {e}"))?;
        let meta = RecordingMeta::load_for_project(&self.project_path)
            .map_err(|error| format!("Failed to load recording metadata: {error}"))?;
        let result = cap_export::preview::render_preview_with_config(
            self.project_path,
            studio_render_config(&meta)?,
            self.frame_time,
            settings,
            self.force_ffmpeg_decoder,
        )
        .await
        .map_err(|e| format!("Preview render error: {e}"))?;

        crate::mark_json_written();
        let mut stdout = stdout();
        serde_json::to_writer(&mut stdout, &result).map_err(|e| e.to_string())?;
        writeln!(&mut stdout).map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())
    }
}

fn emit_export_message(
    stdout: &Arc<Mutex<std::io::Stdout>>,
    message: &ExportProgressMessage<'_>,
) -> Result<(), String> {
    crate::mark_json_written();
    let mut stdout = stdout
        .lock()
        .map_err(|_| "Failed to lock stdout".to_string())?;
    serde_json::to_writer(&mut *stdout, message).map_err(|e| e.to_string())?;
    writeln!(&mut *stdout).map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_affected_exports_include_a_warning() {
        let path = Path::new("copy.mp4");
        let result = |warning| {
            serde_json::to_value(ExportProgressMessage::Completed { path, warning }).unwrap()
        };
        assert_eq!(
            result(None),
            serde_json::json!({"type": "Completed", "path": "copy.mp4"})
        );
        let warning = "This recording has incomplete audio.";
        assert_eq!(result(Some(warning))["warning"], warning);
    }

    #[test]
    fn track_lists_parse_in_a_stable_order() {
        use cap_export::tracks::TrackKind;
        let none = || -> Result<Vec<TrackKind>, String> { panic!("only `all` lists the project") };
        assert_eq!(
            parse_tracks("system-audio, mic,screen,mic", none).unwrap(),
            [
                TrackKind::Screen,
                TrackKind::Microphone,
                TrackKind::SystemAudio
            ]
        );
        assert_eq!(
            parse_tracks("ALL", || Ok(vec![TrackKind::Screen, TrackKind::Camera])).unwrap(),
            [TrackKind::Screen, TrackKind::Camera]
        );
        assert!(parse_tracks("all,screen", none).is_err());
        assert!(parse_tracks(" , ", none).is_err());
        assert!(
            parse_tracks("screen,cursor", none)
                .unwrap_err()
                .contains("Unknown track 'cursor'")
        );
    }

    #[test]
    fn render_config_uses_missing_defaults_and_legacy_captions_without_writing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        std::fs::write(
            path.join("recording-meta.json"),
            br#"{"pretty_name":"Test","segments":[{"display":{"path":"display.mp4","fps":30}}]}"#,
        )
        .unwrap();
        let meta = RecordingMeta::load_for_project(path).unwrap();
        let config = path.join("project-config.json");
        let defaults = studio_render_config(&meta).unwrap();
        assert_eq!(
            serde_json::to_value(defaults).unwrap(),
            serde_json::to_value(ProjectConfiguration::for_new_project()).unwrap()
        );
        assert!(!config.exists());
        let legacy = br#"{"background":{"padding":13}}"#;
        std::fs::write(&config, legacy).unwrap();
        std::fs::write(
            path.join("captions.json"),
            serde_json::to_vec(&cap_project::CaptionsData::default()).unwrap(),
        )
        .unwrap();
        let loaded = studio_render_config(&meta).unwrap();
        assert_eq!(loaded.background.padding, 13.0);
        assert!(loaded.captions.is_some());
        assert_eq!(std::fs::read(&config).unwrap(), legacy);
        std::fs::write(&config, b"broken").unwrap();
        assert!(studio_render_config(&meta).is_err());
    }

    #[test]
    fn assets_resolve_from_desktop_packages_and_ignore_wallpaper_thumbnails() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for (executable, expected) in [
            (
                "Cap.app/Contents/MacOS/cap-cli",
                "Cap.app/Contents/Resources",
            ),
            ("usr/bin/cap-cli", "usr/lib/Cap"),
            ("usr/bin/cap-cli", "usr/lib/cap"),
            ("Cap/cap-cli.exe", "Cap"),
            ("Cap/cap-cli.exe", "Cap/resources"),
        ] {
            let dirs = resource_dirs(Some(&root.join(executable)), Some(root.join("override")));
            assert_eq!(dirs.first(), Some(&root.join("override")));
            assert!(dirs.contains(&root.join(expected)));
        }
        let theme = root.join("macOS");
        std::fs::create_dir(&theme).unwrap();
        for file in ["tahoe.jpg", "tahoe-thumbnail.jpg", "hidden.txt"] {
            std::fs::write(theme.join(file), []).unwrap();
        }
        assert_eq!(wallpaper_files(root), vec![theme.join("tahoe.jpg")]);
    }

    fn playable_instant_project() -> tempfile::TempDir {
        ffmpeg::init().unwrap();
        let project = tempfile::tempdir().unwrap();
        let content = project.path().join("content");
        std::fs::create_dir(&content).unwrap();
        let mut output = ffmpeg::format::output(&content.join("output.mp4")).unwrap();
        let codec = ffmpeg::encoder::find(ffmpeg::codec::Id::MPEG4).unwrap();
        let mut encoder = ffmpeg::codec::Context::new_with_codec(codec)
            .encoder()
            .video()
            .unwrap();
        encoder.set_width(32);
        encoder.set_height(32);
        encoder.set_format(ffmpeg::format::Pixel::YUV420P);
        encoder.set_time_base((1, 30));
        encoder.set_frame_rate(Some((30, 1)));
        encoder.set_flags(ffmpeg::codec::Flags::GLOBAL_HEADER);
        let mut encoder = encoder.open_as(codec).unwrap();
        output.add_stream(codec).unwrap().set_parameters(&encoder);
        output.write_header().unwrap();
        let output_time_base = output.stream(0).unwrap().time_base();
        {
            let mut drain = |encoder: &mut ffmpeg::encoder::video::Encoder, finished: bool| loop {
                let mut packet = ffmpeg::Packet::empty();
                match encoder.receive_packet(&mut packet) {
                    Ok(()) => {
                        packet.set_stream(0);
                        packet.rescale_ts((1, 30), output_time_base);
                        packet.write_interleaved(&mut output).unwrap();
                    }
                    Err(ffmpeg::Error::Other { errno })
                        if !finished && errno == ffmpeg::ffi::EAGAIN =>
                    {
                        break;
                    }
                    Err(ffmpeg::Error::Eof) if finished => break,
                    Err(error) => panic!("Synthetic video encoding failed: {error}"),
                }
            };
            for index in 0..30 {
                let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUV420P, 32, 32);
                frame.data_mut(0).fill(32 + index as u8);
                frame.data_mut(1).fill(128);
                frame.data_mut(2).fill(128);
                frame.set_pts(Some(index));
                encoder.send_frame(&frame).unwrap();
                drain(&mut encoder, false);
            }
            encoder.send_eof().unwrap();
            drain(&mut encoder, true);
        }
        output.write_trailer().unwrap();
        drop(output);
        RecordingMeta {
            project_path: project.path().to_path_buf(),
            platform: None,
            pretty_name: "Owned Instant fixture".into(),
            sharing: None,
            inner: RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Complete {
                fps: 30,
                sample_rate: None,
            }),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        project
    }

    fn failed_studio_project() -> tempfile::TempDir {
        let project = playable_instant_project();
        let path = project.path();
        let segment = path.join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        std::fs::rename(path.join("content/output.mp4"), segment.join("display.mp4")).unwrap();
        let meta = serde_json::json!({
            "pretty_name": "Failed Studio",
            "status": {"status": "Failed", "error": "Capture stopped"},
            "segments": [{"display": {"path": "content/segments/segment-0/display.mp4", "fps": 30}}]
        });
        std::fs::write(path.join("recording-meta.json"), meta.to_string()).unwrap();
        project
    }

    #[tokio::test]
    async fn failed_studio_export_checks_the_saved_timeline_before_recovery() {
        let project = failed_studio_project();
        let path = project.path();
        let meta = std::fs::read(path.join("recording-meta.json")).unwrap();
        let config = path.join("project-config.json");
        for timeline in [
            serde_json::json!({"segments": [{"start": 0.0, "end": 0.5, "timescale": 1.0}], "zoomSegments": []}),
            serde_json::json!({"segments": [{"start": 0.0, "end": 0.964, "timescale": 1.0}], "zoomSegments": []}),
            serde_json::json!({"segments": [{"start": 0.0, "end": 1.0, "timescale": 1.0, "volume": 0.0}], "zoomSegments": []}),
            serde_json::json!({
                "segments": [{"start": 0.0, "end": 1.0, "timescale": 1.0}],
                "zoomSegments": [],
                "captionSegments": [{"id": "a", "start": 0.0, "end": 0.5, "text": "Hello"}]
            }),
        ] {
            crate::project::config_set(
                path.to_path_buf(),
                &serde_json::json!({"timeline": timeline}).to_string(),
                crate::OutputFormat::Text,
            )
            .unwrap();
            let saved = std::fs::read_to_string(&config).unwrap();
            for _ in 0..2 {
                let error = ensure_remuxed(path.to_path_buf()).await.unwrap_err();
                assert!(error.contains("timeline"), "{error}");
                assert_eq!(std::fs::read_to_string(&config).unwrap(), saved);
                assert_eq!(
                    std::fs::read(path.join("recording-meta.json")).unwrap(),
                    meta
                );
            }
        }
    }

    #[tokio::test]
    async fn failed_studio_export_keeps_an_unreadable_config() {
        let project = failed_studio_project();
        let config = project.path().join("project-config.json");
        for saved in ["{", "[]"] {
            std::fs::write(&config, saved).unwrap();
            let error = export_project_default(project.path().to_path_buf())
                .await
                .unwrap_err();
            assert!(error.contains("timeline"), "{error}");
            assert_eq!(std::fs::read_to_string(&config).unwrap(), saved);
        }
    }

    #[tokio::test]
    async fn failed_studio_export_recovers_without_a_config() {
        let project = failed_studio_project();
        let path = project.path();
        ensure_remuxed(path.to_path_buf()).await.unwrap();
        let meta = RecordingMeta::load_for_project(path).unwrap();
        assert!(matches!(
            meta.studio_meta().unwrap().status(),
            cap_project::StudioRecordingStatus::Complete
        ));
    }

    #[tokio::test]
    async fn failed_studio_export_recovers_the_full_recording() {
        let project = failed_studio_project();
        let path = project.path();
        let config = serde_json::json!({
            "timeline": {"segments": [{"recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0}], "zoomSegments": []}
        });
        std::fs::write(path.join("project-config.json"), config.to_string()).unwrap();
        ensure_remuxed(path.to_path_buf()).await.unwrap();
        let meta = RecordingMeta::load_for_project(path).unwrap();
        assert!(matches!(
            meta.studio_meta().unwrap().status(),
            cap_project::StudioRecordingStatus::Complete
        ));
    }

    fn saved_cut(path: &Path) {
        crate::project::config_set(
            path.to_path_buf(),
            r#"{"timeline":{"segments":[{"start":0.0,"end":0.5,"timescale":1.0}],"zoomSegments":[]}}"#,
            crate::OutputFormat::Text,
        ).unwrap();
    }

    #[test]
    fn failed_studio_export_excludes_concurrent_config_writes() {
        let project = failed_studio_project();
        let path = project.path();
        let lock = cap_recording::recovery::RecordingLock::acquire(path).unwrap();
        let result =
            crate::project::config_set(path.to_path_buf(), "{}", crate::OutputFormat::Text);
        assert!(result.is_err());
        assert!(!path.join("project-config.json").exists());
        drop(lock);
        saved_cut(path);
    }

    #[test]
    fn failed_studio_export_reports_an_invalid_lock_directory() {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("recording.cap");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(parent.path().join(".recording-locks"), b"file").unwrap();
        std::fs::write(
            project.join("recording-meta.json"),
            r#"{"pretty_name":"Studio","status":{"status":"Failed","error":"Stopped"},"segments":[]}"#,
        ).unwrap();

        let error = crate::project::config_set(project.clone(), "{}", crate::OutputFormat::Text)
            .unwrap_err();
        assert!(
            error.contains("Recording lock directory is not a directory"),
            "{error}"
        );
        assert!(!project.join("project-config.json").exists());
    }

    #[tokio::test]
    async fn failed_studio_export_checks_before_restoring_a_backup() {
        for staged_config in [false, true] {
            let project = failed_studio_project();
            let path = project.path();
            let workspace = path.join(format!(".recovery-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(workspace.join("staged")).unwrap();
            let meta = std::fs::read(path.join("recording-meta.json")).unwrap();
            let mut original: serde_json::Value = serde_json::from_slice(&meta).unwrap();
            original["status"] = serde_json::json!({"status":"NeedsRemux"});
            std::fs::write(
                workspace.join("original-recording-meta.json"),
                original.to_string(),
            )
            .unwrap();
            std::fs::write(workspace.join("original-project-config.json"), "{}").unwrap();
            if staged_config {
                std::fs::write(workspace.join("staged/project-config.json"), "{}").unwrap();
            }
            let backup = workspace.join("original-segments");
            std::fs::rename(path.join("content/segments"), &backup).unwrap();
            let display = backup.join("segment-0/display.mp4");
            let video = std::fs::read(&display).unwrap();
            saved_cut(path);
            let config = std::fs::read(path.join("project-config.json")).unwrap();
            for _ in 0..2 {
                let error = ensure_remuxed(path.to_path_buf()).await.unwrap_err();
                assert!(error.contains("timeline"), "{error}");
                assert_eq!(
                    std::fs::read(path.join("recording-meta.json")).unwrap(),
                    meta
                );
                assert_eq!(
                    std::fs::read(path.join("project-config.json")).unwrap(),
                    config
                );
                assert_eq!(std::fs::read(&display).unwrap(), video);
                assert!(!path.join("content/segments").exists());
            }
        }
    }

    #[tokio::test]
    async fn failed_studio_export_does_not_rely_on_an_audio_placeholder() {
        let project = failed_studio_project();
        let path = project.path();
        let audio = failed_recording_with_sound_only();
        let mic = "content/segments/segment-0/audio-input.ogg";
        std::fs::copy(audio.path().join(mic), path.join(mic)).unwrap();
        let mut meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("recording-meta.json")).unwrap())
                .unwrap();
        meta["audioOnly"] = true.into();
        meta["segments"][0]["mic"] = serde_json::json!({"path":mic});
        std::fs::write(path.join("recording-meta.json"), meta.to_string()).unwrap();
        assert!(
            RecordingMeta::load_for_project(path)
                .unwrap()
                .studio_meta()
                .unwrap()
                .is_audio_only()
        );
        let config = r#"{"timeline":{"segments":[{"start":0.0,"end":1.0,"timescale":1.0}],"zoomSegments":[]}}"#;
        std::fs::write(path.join("project-config.json"), config).unwrap();
        let display = path.join("content/segments/segment-0/display.mp4");
        let video = std::fs::read(&display).unwrap();
        for _ in 0..2 {
            let error = ensure_remuxed(path.to_path_buf()).await.unwrap_err();
            assert!(error.contains("timeline"), "{error}");
            assert_eq!(std::fs::read(&display).unwrap(), video);
            assert_eq!(
                std::fs::read_to_string(path.join("project-config.json")).unwrap(),
                config
            );
            assert_eq!(
                std::fs::read_to_string(path.join("recording-meta.json")).unwrap(),
                meta.to_string()
            );
        }
    }

    fn check_export_refusal(args: &[&str]) {
        use clap::Parser;
        let project = failed_studio_project();
        saved_cut(project.path());
        let exports = tempfile::tempdir().unwrap();
        let mut command = vec![
            std::ffi::OsString::from("cap"),
            "export".into(),
            project.path().as_os_str().to_owned(),
        ];
        command.extend(args.iter().map(std::ffi::OsString::from));
        command.extend([
            "--output".into(),
            exports.path().join("out").into_os_string(),
        ]);
        let Some(crate::Commands::Export(export)) =
            crate::Cli::try_parse_from(command).unwrap().command
        else {
            unreachable!()
        };
        let error = std::thread::Builder::new()
            .stack_size(crate::TOKIO_WORKER_THREAD_STACK_SIZE)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(export.run(false))
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap_err();
        assert!(error.contains("timeline"), "{error}");
    }

    #[test]
    fn failed_studio_export_single() {
        check_export_refusal(&[]);
    }

    #[test]
    fn failed_studio_export_batch() {
        let temp = tempfile::tempdir().unwrap();
        check_export_refusal(&[temp.path().join("missing.cap").to_str().unwrap()]);
    }

    #[test]
    fn failed_studio_export_tracks() {
        check_export_refusal(&["--tracks", "screen"]);
    }

    #[tokio::test]
    async fn failed_studio_export_for_upload() {
        let project = failed_studio_project();
        saved_cut(project.path());
        let error = export_project_default(project.path().to_path_buf())
            .await
            .unwrap_err();
        assert!(error.contains("timeline"), "{error}");
    }

    /// A Studio recording whose capture failed and that kept only its
    /// microphone.
    fn failed_recording_with_sound_only() -> tempfile::TempDir {
        use cap_enc_ffmpeg::{ogg::OggFile, opus::OpusEncoder};
        use cap_project::{Cursors, MultipleSegments, StudioRecordingMeta, StudioRecordingStatus};
        use ffmpeg::{ChannelLayout, format::Sample, format::sample::Type};

        ffmpeg::init().unwrap();
        let project = tempfile::tempdir().unwrap();
        let segment = project.path().join("content/segments/segment-0");
        std::fs::create_dir_all(&segment).unwrap();
        let mut sound = OggFile::init(
            segment.join("audio-input.ogg"),
            OpusEncoder::factory(cap_media_info::AudioInfo::new_raw(
                Sample::F32(Type::Packed),
                48_000,
                1,
            )),
        )
        .unwrap();
        for block in 0..150i64 {
            let mut frame =
                ffmpeg::frame::Audio::new(Sample::F32(Type::Packed), 1024, ChannelLayout::MONO);
            frame.set_rate(48_000);
            frame.set_pts(Some(block * 1024));
            for (index, value) in frame.data_mut(0)[..4096].chunks_exact_mut(4).enumerate() {
                let position = (block * 1024) as f32 + index as f32;
                let sample = (position * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.25;
                value.copy_from_slice(&sample.to_ne_bytes());
            }
            sound
                .queue_frame(
                    frame,
                    std::time::Duration::from_secs_f64(block as f64 * 1024.0 / 48_000.0),
                )
                .unwrap();
        }
        sound.finish().unwrap().unwrap();
        RecordingMeta {
            project_path: project.path().to_path_buf(),
            platform: None,
            pretty_name: "Failed with sound only".into(),
            sharing: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
                inner: MultipleSegments {
                    segments: Vec::new(),
                    cursors: Cursors::default(),
                    status: Some(StudioRecordingStatus::Failed {
                        error: "display: capture failed".into(),
                    }),
                    cursor_shape_version: 0,
                    audio_only: false,
                    blank: false,
                },
            })),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        project
    }

    #[tokio::test]
    async fn a_failed_recording_that_kept_only_sound_is_left_as_it_failed() {
        fn kept(project: &Path) -> Vec<(PathBuf, Vec<u8>)> {
            let mut kept = vec![(
                PathBuf::from("recording-meta.json"),
                std::fs::read(project.join("recording-meta.json")).unwrap(),
            )];
            let mut pending = vec![project.join("content")];
            while let Some(directory) = pending.pop() {
                for entry in std::fs::read_dir(&directory).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        pending.push(path);
                    } else {
                        kept.push((
                            path.strip_prefix(project).unwrap().to_path_buf(),
                            std::fs::read(&path).unwrap(),
                        ));
                    }
                }
            }
            kept.sort();
            kept
        }

        let project = failed_recording_with_sound_only();
        let failed = kept(project.path());

        assert_eq!(
            crate::record::salvage_failed_studio(project.path()),
            Ok(false)
        );
        assert!(kept(project.path()) == failed);

        let exports = tempfile::tempdir().unwrap();
        let destination = exports.path().join("export.mp4");
        let exported = Export::export_project(
            project.path(),
            Some(destination.clone()),
            settings_from_flags(&ExportFlags::default()).unwrap(),
            ExportInput::default(),
            false,
            false,
            &Arc::new(Mutex::new(stdout())),
        )
        .await;

        assert!(exported.is_err(), "the export must still refuse");
        assert!(!destination.exists());
        assert!(kept(project.path()) == failed);
    }

    #[test]
    #[ignore = "requires a wgpu adapter"]
    fn instant_frame_reads_the_completed_movie() {
        run_render_test(check_instant_frames);
    }

    fn run_render_test<F: Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(crate::TOKIO_WORKER_THREAD_STACK_SIZE)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(test());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    async fn check_instant_frames() {
        use clap::Parser;

        let project = playable_instant_project();
        let source = project.path().join("content/output.mp4");
        let before = std::fs::read(&source).unwrap();
        let metadata = project.path().join("recording-meta.json");
        let original_meta = std::fs::read(&metadata).unwrap();
        let output = tempfile::tempdir().unwrap();
        let mut levels = Vec::new();
        for index in ["0", "27"] {
            let path = output.path().join(format!("frame-{index}.png"));
            let command = crate::Cli::try_parse_from([
                "cap",
                "project",
                "frame",
                project.path().to_str().unwrap(),
                "--frame",
                index,
                "--fps",
                "30",
                "--resolution",
                "32x32",
                "--force-ffmpeg-decoder",
                "--output",
                path.to_str().unwrap(),
            ])
            .unwrap();
            crate::run(command).await.map_err(|e| e.describe()).unwrap();
            let png = image::open(path).unwrap().into_rgba8();
            assert_eq!(png.dimensions(), (32, 32));
            levels.push(png.get_pixel(16, 16)[0]);
        }
        assert!(levels[1] > levels[0], "{levels:?}");
        assert_eq!(std::fs::read(source).unwrap(), before);
        assert_eq!(std::fs::read(metadata).unwrap(), original_meta);
        assert!(!project.path().join("project-config.json").exists());
        assert!(!project.path().join("output").exists());
    }

    #[tokio::test]
    async fn instant_export_preserves_a_hard_link_to_the_recording() {
        let project = playable_instant_project();
        let source = project.path().join("content/output.mp4");
        let before = std::fs::read(&source).unwrap();
        let destination = project.path().join("export.mp4");
        std::fs::hard_link(&source, &destination).unwrap();

        Export::export_project(
            project.path(),
            Some(destination.clone()),
            settings_from_flags(&ExportFlags::default()).unwrap(),
            ExportInput::default(),
            false,
            false,
            &Arc::new(Mutex::new(stdout())),
        )
        .await
        .unwrap();

        assert_eq!(std::fs::read(&source).unwrap(), before);
        assert_eq!(std::fs::read(&destination).unwrap(), before);
    }

    #[test]
    fn a_late_verification_failure_is_visible_even_after_an_earlier_audio_warning() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let content = root.join("content");
        let previous = Some("This recording has incomplete audio.");
        let unverified =
            Some("The recording was copied, but its audio and video could not be verified.");
        std::fs::create_dir(&content).unwrap();
        assert_eq!(copied_instant_warning(root, previous), previous);
        std::fs::remove_dir(&content).unwrap();
        assert_eq!(copied_instant_warning(root, None), unverified);
        std::fs::write(&content, b"inaccessible").unwrap();
        assert_eq!(copied_instant_warning(root, previous), unverified);
    }

    #[test]
    fn incomplete_video_is_validated_and_late_loss_is_reported() {
        let project = playable_instant_project();
        let path = project.path();
        assert_eq!(copied_instant_warning(path, None), None);
        std::fs::write(path.join("content/.instant-video-incomplete"), []).unwrap();
        let warning = copied_instant_warning(path, None);
        assert_eq!(warning, Some("This recording has incomplete video."));
        assert!(completed_instant_output(path).unwrap().is_some());
        let mut meta = RecordingMeta::load_for_project(path).unwrap();
        meta.inner = RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error: cap_recording::instant_video::INCOMPLETE_MESSAGE.into(),
        });
        meta.save_for_project().unwrap();
        assert!(completed_instant_output(path).unwrap().is_some());
        std::fs::write(path.join("content/.instant-audio-incomplete"), []).unwrap();
        assert_eq!(
            copied_instant_warning(path, warning),
            Some("This recording has incomplete audio and video.")
        );
        std::fs::write(path.join("content/output.mp4"), b"broken").unwrap();
        assert!(completed_instant_output(path).unwrap().is_none());
    }

    #[test]
    fn saved_upload_error_blocks_sharing_but_allows_verified_local_copy() {
        let project = playable_instant_project();
        let path = project.path();
        let mut meta = RecordingMeta::load_for_project(path).unwrap();
        let message = cap_recording::instant_video::INCOMPLETE_MESSAGE;
        meta.upload = Some(cap_project::UploadMeta::Failed {
            error: message.into(),
        });
        meta.save_for_project().unwrap();
        let bytes = std::fs::read(path.join("recording-meta.json")).unwrap();
        assert_eq!(copied_instant_warning(path, None), Some(message));
        assert_eq!(
            crate::instant_integrity::redact_for_display(path, &mut meta).as_deref(),
            Some(message)
        );
        assert!(meta.sharing.is_none() && meta.upload.is_none());
        assert_eq!(
            std::fs::read(path.join("recording-meta.json")).unwrap(),
            bytes
        );
        assert!(completed_instant_output(path).unwrap().is_some());
    }

    #[test]
    fn incomplete_audio_export_requires_both_a_validated_copy_and_a_known_failure() {
        let project = playable_instant_project();
        let path = project.path();
        let mut meta = RecordingMeta::load_for_project(path).unwrap();
        meta.inner = RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error: cap_recording::instant_audio::INCOMPLETE_MESSAGE.into(),
        });
        meta.save_for_project().unwrap();
        assert_eq!(
            copied_instant_warning(path, None),
            Some(cap_recording::instant_audio::INCOMPLETE_MESSAGE)
        );
        assert!(completed_instant_output(path).unwrap().is_some());
        std::fs::write(path.join("content/.instant-audio-incomplete"), []).unwrap();
        let output = path.join("content/output.mp4");
        assert_eq!(
            completed_instant_output(path).unwrap().as_ref(),
            Some(&output)
        );
        meta.inner = RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error: "other failure".into(),
        });
        meta.save_for_project().unwrap();
        assert!(completed_instant_output(path).unwrap().is_none());
    }

    #[tokio::test]
    async fn local_failed_copy_leaves_interrupted_publication_and_requested_audio_intact() {
        let project = playable_instant_project();
        let path = project.path();
        let mut meta = RecordingMeta::load_for_project(path).unwrap();
        meta.inner = RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error: cap_recording::instant_video::INCOMPLETE_MESSAGE.into(),
        });
        meta.save_for_project().unwrap();
        let pending = path.join(".recovery-publication.json");
        std::fs::write(&pending, b"interrupted").unwrap();
        ensure_remuxed(path.to_path_buf()).await.unwrap();
        assert_eq!(std::fs::read(&pending).unwrap(), b"interrupted");
        std::fs::remove_file(pending).unwrap();
        let intent = path.join("instant-upload.json");
        std::fs::write(&intent, br#"{"requested_audio":true}"#).unwrap();
        assert!(completed_instant_output(path).is_err());
        std::fs::remove_file(intent).unwrap();
        assert!(completed_instant_output(path).unwrap().is_some());
        std::fs::create_dir(path.join("content/audio")).unwrap();
        assert!(completed_instant_output(path).is_err());
    }

    #[test]
    fn local_failed_copy_keeps_audio_intent_without_inventing_a_track() {
        let project = playable_instant_project();
        let path = project.path();
        let intent = path.join("instant-upload.json");
        std::fs::write(&intent, br#"{"requested_audio":true}"#).unwrap();
        let mut meta = RecordingMeta::load_for_project(path).unwrap();
        assert!(completed_instant_output(path).is_err());
        meta.inner = RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error: cap_recording::instant_audio::INCOMPLETE_MESSAGE.into(),
        });
        meta.save_for_project().unwrap();
        assert!(completed_instant_output(path).unwrap().is_some());
        assert!(crate::instant_integrity::require_publishable_project(path).is_err());
        std::fs::create_dir(path.join("content/audio")).unwrap();
        assert!(completed_instant_output(path).is_err());
        assert_eq!(
            std::fs::read(intent).unwrap(),
            br#"{"requested_audio":true}"#
        );
    }

    #[tokio::test]
    async fn completed_instant_export_is_read_only_while_upload_owns_the_project() {
        let project = playable_instant_project();
        std::fs::create_dir(project.path().join("content/audio")).unwrap();
        let output = project.path().join("content/output.mp4");
        let before = std::fs::read(&output).unwrap();
        let _upload = cap_recording::upload_resume::UploadLock::acquire(project.path()).unwrap();
        assert_eq!(
            prepare_instant_output(project.path().to_path_buf())
                .await
                .unwrap(),
            output
        );
        let exported = project.path().join("copy.mp4");
        assert_eq!(
            copy_instant_output(&output, exported.clone()).unwrap(),
            exported
        );
        assert_eq!(std::fs::read(&output).unwrap(), before);
        assert_eq!(std::fs::read(&exported).unwrap(), before);
        assert!(!project.path().join(".recovery.lock").exists());
    }

    fn playable_studio_project() -> tempfile::TempDir {
        let project = playable_instant_project();
        std::fs::rename(
            project.path().join("content/output.mp4"),
            project.path().join("display.mp4"),
        )
        .unwrap();
        let audio = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2",
                "-ac",
                "2",
                "-c:a",
                "aac",
            ])
            .arg(project.path().join("mic.m4a"))
            .output()
            .unwrap();
        assert!(audio.status.success(), "{audio:?}");
        std::fs::write(
            project.path().join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "CLI streaming test",
                "segments": [{
                    "display": {"path": "display.mp4", "fps": 30, "start_time": 0.0},
                    "mic": {"path": "mic.m4a", "start_time": 0.0}
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        cap_project::ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{
                        "recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0
                    }],
                    "zoomSegments": []
                }))
                .unwrap(),
            ),
            ..Default::default()
        }
        .write(project.path())
        .unwrap();
        project
    }

    #[test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    fn studio_mov_preserves_the_last_frame_interval() {
        run_render_test(|| async {
            let project = playable_studio_project();
            let output = project.path().join("timeline.mov");
            let settings = settings_from_flags(&ExportFlags {
                format: Some(ExportFormat::Mov),
                resolution: Some("64x64".into()),
                fps: Some(30),
                ..Default::default()
            })
            .unwrap();
            let prepared = settings
                .prepare(
                    ExporterBase::builder(project.path().to_path_buf())
                        .with_force_ffmpeg_decoder(true)
                        .with_output_path(output.clone()),
                )
                .await
                .unwrap();
            prepared.export(|_| true).await.unwrap();
            let mut file = ffmpeg::format::input(&output).unwrap();
            let mut count = 0;
            for (stream, packet) in file.packets() {
                let scale = f64::from(stream.time_base());
                let time = packet.pts().unwrap() as f64 * scale;
                let expected = f64::from(count) / 30.0;
                assert!(
                    (time - expected).abs() < 0.00001,
                    "frame {count} at {time}s"
                );
                count += 1;
            }
            assert_eq!(count, 30);
        });
    }

    #[test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    fn studio_mp4_streams_on_first_and_repeat_exports_unless_reserved_without_streaming() {
        run_render_test(check_studio_mp4_preparation);
    }

    async fn check_studio_mp4_preparation() {
        let project = playable_studio_project();
        let output = project.path().join("render.mp4");
        let settings = settings_from_flags(&ExportFlags {
            fps: Some(30),
            resolution: Some("64x64".into()),
            force_ffmpeg_decoder: true,
            ..Default::default()
        })
        .unwrap();
        let builder = || {
            ExporterBase::builder(project.path().to_path_buf())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(output.clone())
        };
        let prepared = settings.prepare(builder()).await.unwrap();
        assert!(matches!(&prepared, PreparedExport::Mp4(_, base) if base.uses_streaming_audio()));
        assert_eq!(prepared.total_frames(30), 30);
        assert_eq!(prepared.export(|_| true).await.unwrap(), output);
        let original = std::fs::read(&output).unwrap();
        let prepared = settings.prepare(builder()).await.unwrap();
        assert!(matches!(&prepared, PreparedExport::Mp4(_, base) if base.uses_streaming_audio()));
        assert_eq!(
            prepared.export(|_| false).await.unwrap_err(),
            "Exporter error: Export cancelled"
        );
        assert_eq!(std::fs::read(&output).unwrap(), original);

        let meta = RecordingMeta::load_for_project(project.path()).unwrap();
        let reserved = StudioOutput::new(
            &meta,
            &export_project_config(project.path(), &meta),
            Some(output.clone()),
            "mp4",
        )
        .unwrap();
        let builder_reserved = reserved
            .builder(project.path().to_path_buf())
            .unwrap()
            .with_force_ffmpeg_decoder(true);
        let prepared = settings.prepare(builder_reserved).await.unwrap();
        assert!(matches!(&prepared, PreparedExport::Mp4(_, base) if !base.uses_streaming_audio()));
        drop(prepared);
        assert_eq!(std::fs::read(&output).unwrap(), original);

        for format in [ExportFormat::Gif, ExportFormat::Mov] {
            let settings = settings_from_flags(&ExportFlags {
                format: Some(format),
                ..Default::default()
            })
            .unwrap();
            let prepared = settings.prepare(builder()).await.unwrap();
            assert!(matches!(
                prepared,
                PreparedExport::Gif(_, _) | PreparedExport::Mov(_, _)
            ));
        }
    }

    #[test]
    #[ignore = "requires ffmpeg, ffprobe and a wgpu adapter"]
    fn studio_mp4_rejects_damaged_audio_after_the_selected_video() {
        run_render_test(check_damaged_studio_audio);
    }

    async fn check_damaged_studio_audio() {
        let project = playable_studio_project();
        let audio = project.path().join("mic.m4a");
        let packets = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_packets",
                "-show_entries",
                "packet=pts_time,pos,size",
                "-of",
                "json",
            ])
            .arg(&audio)
            .output()
            .unwrap();
        assert!(packets.status.success());
        let packets: serde_json::Value = serde_json::from_slice(&packets.stdout).unwrap();
        let packet = packets["packets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|packet| packet["pts_time"].as_str().unwrap().parse::<f64>().unwrap() > 1.5)
            .unwrap();
        let position: usize = packet["pos"].as_str().unwrap().parse().unwrap();
        let size: usize = packet["size"].as_str().unwrap().parse().unwrap();
        let mut bytes = std::fs::read(&audio).unwrap();
        bytes[position..position + size].fill(0xff);
        std::fs::write(audio, bytes).unwrap();

        let output = project.path().join("render.mp4");
        let settings = settings_from_flags(&ExportFlags {
            fps: Some(30),
            resolution: Some("64x64".into()),
            ..Default::default()
        })
        .unwrap();
        let prepare = || {
            settings.prepare(
                ExporterBase::builder(project.path().to_path_buf())
                    .with_force_ffmpeg_decoder(true)
                    .with_output_path(output.clone()),
            )
        };
        let error = prepare().await.unwrap().export(|_| true).await.unwrap_err();
        assert!(error.contains("mic.m4a"), "{error}");
        assert!(error.contains("send-packet"), "{error}");
        assert!(!output.exists());

        std::fs::write(&output, b"previous export").unwrap();
        let error = prepare().await.unwrap().export(|_| true).await.unwrap_err();
        assert!(error.contains("mic.m4a"), "{error}");
        assert!(error.contains("send-packet"), "{error}");
        assert_eq!(std::fs::read(&output).unwrap(), b"previous export");
    }

    #[tokio::test]
    async fn instant_export_needing_repair_cannot_rewrite_an_owned_upload() {
        let project = playable_instant_project();
        std::fs::create_dir(project.path().join("content/audio")).unwrap();
        let output = project.path().join("content/output.mp4");
        std::fs::write(&output, b"broken media must remain available for repair").unwrap();
        let before = std::fs::read(&output).unwrap();
        let _upload = cap_recording::upload_resume::UploadLock::acquire(project.path()).unwrap();
        let error = prepare_instant_output(project.path().to_path_buf())
            .await
            .unwrap_err();
        assert!(error.contains("Another upload owns this recording"));
        assert_eq!(std::fs::read(&output).unwrap(), before);
        assert!(!project.path().join(".recovery.lock").exists());
    }

    #[tokio::test]
    async fn instant_export_cannot_ignore_persisted_or_recorded_audio() {
        for intent in ["tauri-upload.json", "instant-upload.json", "audio-media"] {
            let project = playable_instant_project();
            let output = project.path().join("content/output.mp4");
            let before = std::fs::read(&output).unwrap();
            match intent {
                "tauri-upload.json" => {
                    std::fs::write(project.path().join(intent), br#"{"required_audio":true}"#)
                        .unwrap();
                }
                "instant-upload.json" => {
                    std::fs::write(project.path().join(intent), br#"{"requested_audio":true}"#)
                        .unwrap();
                }
                _ => {
                    let audio = project.path().join("content/audio");
                    std::fs::create_dir(&audio).unwrap();
                    std::fs::write(audio.join("segment_001.m4s"), b"retained audio source")
                        .unwrap();
                }
            }
            let _upload =
                cap_recording::upload_resume::UploadLock::acquire(project.path()).unwrap();
            assert!(
                prepare_instant_output(project.path().to_path_buf())
                    .await
                    .is_err()
            );
            assert_eq!(std::fs::read(output).unwrap(), before);
        }
    }

    #[test]
    fn default_flags_produce_maximum_mp4_1080p60() {
        let settings = settings_from_flags(&ExportFlags::default()).unwrap();
        match settings {
            CliExportSettings::Mp4(s) => {
                assert_eq!(s.fps, 60);
                assert_eq!(s.resolution_base, XY::new(1920, 1080));
                assert!(matches!(
                    s.compression,
                    cap_export::mp4::ExportCompression::Maximum
                ));
                assert!(!s.optimize_filesize);
            }
            _ => panic!("expected mp4 settings"),
        }
    }

    #[test]
    fn gif_default_fps_is_30() {
        let settings = settings_from_flags(&ExportFlags {
            format: Some(ExportFormat::Gif),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(settings.fps(), 30);
        assert!(matches!(settings, CliExportSettings::Gif(_)));
    }

    #[test]
    fn resolution_and_fps_overrides_apply() {
        let settings = settings_from_flags(&ExportFlags {
            format: Some(ExportFormat::Mp4),
            fps: Some(24),
            resolution: Some("1280x720".to_string()),
            quality: Some(QualityArg::Web),
            ..Default::default()
        })
        .unwrap();
        match settings {
            CliExportSettings::Mp4(s) => {
                assert_eq!(s.fps, 24);
                assert_eq!(s.resolution_base, XY::new(1280, 720));
                assert!(matches!(
                    s.compression,
                    cap_export::mp4::ExportCompression::Web
                ));
            }
            _ => panic!("expected mp4 settings"),
        }
    }

    #[test]
    fn parse_resolution_accepts_upper_and_lower_x() {
        assert_eq!(parse_resolution("800x600").unwrap(), XY::new(800, 600));
        assert_eq!(parse_resolution("800X600").unwrap(), XY::new(800, 600));
    }

    #[test]
    fn parse_resolution_rejects_garbage() {
        assert!(parse_resolution("nonsense").is_err());
        assert!(parse_resolution("1920x").is_err());
        assert!(parse_resolution("0x1080").is_err());
    }

    #[test]
    fn zero_fps_is_rejected() {
        let result = settings_from_flags(&ExportFlags {
            fps: Some(0),
            ..Default::default()
        });
        assert!(result.is_err());
    }

    #[test]
    fn settings_json_rejects_zero_fps_and_resolution_like_the_flags() {
        let json = |format: &str, fps: u32, x: u32, y: u32| {
            format!(
                r#"{{"format":"{format}","fps":{fps},"resolution_base":{{"x":{x},"y":{y}}},"compression":"Maximum","custom_bpp":null,"quality":null,"cursor_only":false}}"#
            )
        };
        for format in ["Mp4", "Gif", "Mov"] {
            assert!(
                settings_from_json(&json(format, 30, 1280, 720)).is_ok(),
                "{format}"
            );
            assert!(
                settings_from_json(&json(format, 0, 1280, 720)).is_err(),
                "{format}"
            );
            assert!(
                settings_from_json(&json(format, 30, 0, 0)).is_err(),
                "{format}"
            );
            assert!(
                settings_from_json(&json(format, 30, 1280, 0)).is_err(),
                "{format}"
            );
        }
    }

    #[test]
    fn quality_with_gif_is_rejected() {
        let result = settings_from_flags(&ExportFlags {
            format: Some(ExportFormat::Gif),
            quality: Some(QualityArg::Social),
            ..Default::default()
        });
        assert!(result.is_err());
    }

    #[test]
    fn quality_with_mov_is_rejected() {
        let result = settings_from_flags(&ExportFlags {
            format: Some(ExportFormat::Mov),
            quality: Some(QualityArg::Social),
            ..Default::default()
        });
        assert!(result.is_err());
    }

    #[test]
    fn settings_json_accepts_lowercase_and_pascalcase_format_tags() {
        let lower = r#"{"format":"mp4","fps":30,"resolution_base":{"x":1280,"y":720},"compression":"Web","custom_bpp":null}"#;
        assert!(matches!(
            serde_json::from_str::<CliExportSettings>(lower).unwrap(),
            CliExportSettings::Mp4(_)
        ));
        let pascal = lower.replace("\"mp4\"", "\"Mp4\"");
        assert!(matches!(
            serde_json::from_str::<CliExportSettings>(&pascal).unwrap(),
            CliExportSettings::Mp4(_)
        ));
    }

    #[test]
    fn optimize_filesize_only_for_mp4() {
        assert!(
            settings_from_flags(&ExportFlags {
                format: Some(ExportFormat::Mov),
                optimize_filesize: true,
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn single_project_keeps_output_and_default_forms() {
        let (projects, output) =
            split_projects_and_output(vec![PathBuf::from("/tmp/a.cap")], None).unwrap();
        assert_eq!(projects, vec![PathBuf::from("/tmp/a.cap")]);
        assert_eq!(output, None);

        let (projects, output) = split_projects_and_output(
            vec![PathBuf::from("/tmp/a.cap"), PathBuf::from("/tmp/out.mp4")],
            None,
        )
        .unwrap();
        assert_eq!(projects, vec![PathBuf::from("/tmp/a.cap")]);
        assert_eq!(output, Some(PathBuf::from("/tmp/out.mp4")));
    }

    #[test]
    fn several_projects_are_all_inputs_with_optional_trailing_output() {
        let (projects, output) = split_projects_and_output(
            vec![
                PathBuf::from("/tmp/a.cap"),
                PathBuf::from("/tmp/b.cap"),
                PathBuf::from("/tmp/out"),
            ],
            None,
        )
        .unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(output, Some(PathBuf::from("/tmp/out")));

        let (projects, output) = split_projects_and_output(
            vec![PathBuf::from("/tmp/a.cap"), PathBuf::from("/tmp/b.cap")],
            None,
        )
        .unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(output, None);
    }

    #[test]
    fn output_flag_makes_every_positional_a_project() {
        let (projects, output) = split_projects_and_output(
            vec![
                PathBuf::from("/tmp/a.cap"),
                PathBuf::from("/tmp/missing-project"),
            ],
            Some(PathBuf::from("/tmp/out")),
        )
        .unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(output, Some(PathBuf::from("/tmp/out")));
    }

    #[test]
    fn batch_plans_one_output_per_project() {
        let planned = plan_batch_outputs(
            vec![
                PathBuf::from("/tmp/one/Talk.cap"),
                PathBuf::from("/tmp/two/Demo.cap"),
            ],
            Path::new("/tmp/exports"),
            "mp4",
        )
        .unwrap();
        assert_eq!(planned[0].1, PathBuf::from("/tmp/exports/Talk.mp4"));
        assert_eq!(planned[1].1, PathBuf::from("/tmp/exports/Demo.mp4"));
    }

    #[test]
    fn batch_rejects_duplicate_output_names() {
        let result = plan_batch_outputs(
            vec![
                PathBuf::from("/tmp/one/Talk.cap"),
                PathBuf::from("/tmp/two/talk.cap"),
            ],
            Path::new("/tmp/exports"),
            "mp4",
        );
        assert!(result.is_err());
    }

    #[test]
    fn batch_keeps_dotted_project_names() {
        let planned = plan_batch_outputs(
            vec![
                PathBuf::from("/tmp/one/release.v1"),
                PathBuf::from("/tmp/two/release.v2"),
            ],
            Path::new("/tmp/exports"),
            "mp4",
        )
        .unwrap();
        assert_eq!(planned[0].1, PathBuf::from("/tmp/exports/release.v1.mp4"));
        assert_eq!(planned[1].1, PathBuf::from("/tmp/exports/release.v2.mp4"));
    }

    fn parsed_export(args: &[&str]) -> Export {
        use clap::Parser;

        let command = ["cap", "export", "project.cap"]
            .into_iter()
            .chain(args.iter().copied());
        let Some(crate::Commands::Export(export)) =
            crate::Cli::try_parse_from(command).unwrap().command
        else {
            unreachable!()
        };
        export
    }

    #[test]
    fn output_extension_picks_the_container_when_no_format_is_given() {
        let export = parsed_export(&[]);
        let settings = |output: &str| export.resolve_settings(Some(Path::new(output))).unwrap();

        assert!(matches!(settings("demo.gif"), CliExportSettings::Gif(_)));
        assert!(matches!(settings("DEMO.MOV"), CliExportSettings::Mov(_)));
        assert!(matches!(settings("demo.mp4"), CliExportSettings::Mp4(_)));
        assert!(matches!(settings("demo.webm"), CliExportSettings::Mp4(_)));
        assert!(matches!(settings("demo"), CliExportSettings::Mp4(_)));
        assert_eq!(settings("demo.gif").fps(), 30);
        assert_eq!(settings("demo.mov").fps(), 60);
        assert!(matches!(
            export.resolve_settings(None).unwrap(),
            CliExportSettings::Mp4(_)
        ));
    }

    #[test]
    fn a_folder_named_like_a_container_does_not_pick_the_format() {
        let export = parsed_export(&[]);
        let settings = |output: &Path| export.resolve_settings(Some(output)).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("exports.gif");

        assert!(matches!(settings(&folder), CliExportSettings::Gif(_)));
        std::fs::create_dir(&folder).unwrap();
        assert!(matches!(settings(&folder), CliExportSettings::Mp4(_)));
    }

    #[test]
    fn a_trailing_separator_does_not_pick_the_format() {
        let export = parsed_export(&[]);
        let output = format!("not-created.gif{}", std::path::MAIN_SEPARATOR);
        let settings = export.resolve_settings(Some(Path::new(&output)));
        assert!(matches!(settings.unwrap(), CliExportSettings::Mp4(_)));
    }

    #[test]
    fn explicit_format_wins_over_the_output_extension() {
        let export = parsed_export(&["--format", "mp4"]);
        let settings = export.resolve_settings(Some(Path::new("demo.gif")));
        assert!(matches!(settings.unwrap(), CliExportSettings::Mp4(_)));
    }

    #[test]
    fn settings_json_is_not_overridden_by_the_output_extension() {
        let export = parsed_export(&[
            "--settings-json",
            r#"{"format":"Mp4","fps":24,"resolution_base":{"x":640,"y":360},"compression":"Maximum","custom_bpp":null}"#,
        ]);
        let settings = export.resolve_settings(Some(Path::new("demo.gif")));
        assert!(matches!(settings.unwrap(), CliExportSettings::Mp4(_)));
    }
}
