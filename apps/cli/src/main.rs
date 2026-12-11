mod account;
mod activity;
mod agent_auth;
mod agent_client;
mod agents;
mod analytics;
mod asset;
mod atomic;
mod automation;
mod caps;
mod confirmation;
mod credentials;
mod developer_media;
mod developers;
mod doctor;
mod edit;
mod export;
mod file_identity;
mod frame;
mod guide;
mod instant_integrity;
mod jobs;
mod library;
mod mcp;
mod notifications;
mod organizations;
mod project;
mod record;
mod recordings;
mod screenshot;
mod selftest;
mod session;
mod targets;
mod update;
mod upload;

use std::{
    io::{IsTerminal, Write, stderr, stdout},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use export::{Export, ExportPreview};
use record::RecordStart;
use serde::Serialize;
use tracing_subscriber::{filter::LevelFilter, layer::SubscriberExt, util::SubscriberInitExt};

const TOKIO_WORKER_THREAD_STACK_SIZE: usize = 16 * 1024 * 1024;
static JSON_WRITTEN: AtomicBool = AtomicBool::new(false);
const ANSI_RESET: &str = "\x1b[0m";
const ANSI_BOLD: &str = "\x1b[1m";
const ANSI_BLUE: &str = "\x1b[38;2;71;133;255m";
const ANSI_SOFT_BLUE: &str = "\x1b[38;2;173;201;255m";
const ANSI_WHITE: &str = "\x1b[38;2;255;255;255m";
const ANSI_MUTED: &str = "\x1b[38;2;118;128;145m";

const WELCOME_LINES: &[&[(&str, &str)]] = &[
    &[(ANSI_BLUE, "      ██████████")],
    &[
        (ANSI_BLUE, "    ███"),
        (ANSI_SOFT_BLUE, "████████"),
        (ANSI_BLUE, "███"),
        (ANSI_BOLD, "     ____"),
    ],
    &[
        (ANSI_BLUE, "  ███"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_WHITE, "████████"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_BLUE, "███"),
        (ANSI_BOLD, "    / ___|__ _ _ __"),
    ],
    &[
        (ANSI_BLUE, "  ██"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_WHITE, "██████████"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_BLUE, "██"),
        (ANSI_BOLD, "   | |   / _` | '_ \\"),
    ],
    &[
        (ANSI_BLUE, "  ██"),
        (ANSI_SOFT_BLUE, "█"),
        (ANSI_WHITE, "████████████"),
        (ANSI_SOFT_BLUE, "█"),
        (ANSI_BLUE, "██"),
        (ANSI_BOLD, "   | |__| (_| | |_) |"),
    ],
    &[
        (ANSI_BLUE, "  ██"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_WHITE, "██████████"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_BLUE, "██"),
        (ANSI_BOLD, "    \\____\\__,_| .__/"),
    ],
    &[
        (ANSI_BLUE, "  ███"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_WHITE, "████████"),
        (ANSI_SOFT_BLUE, "██"),
        (ANSI_BLUE, "███"),
        (ANSI_BOLD, "              |_|"),
    ],
    &[
        (ANSI_BLUE, "    ███"),
        (ANSI_SOFT_BLUE, "████████"),
        (ANSI_BLUE, "███"),
    ],
    &[(ANSI_BLUE, "      ██████████")],
    &[],
    &[(
        ANSI_BOLD,
        "  Record, edit, and share screen recordings from the command line.",
    )],
    &[],
    &[(ANSI_BLUE, "  cap record start --screen <id> --detach")],
    &[(
        ANSI_MUTED,
        "  cap targets     cap doctor     cap guide --json     cap --help",
    )],
];

/// Long-form help epilogue. Agents read `cap --help` before doing anything, so the conventions they
/// need to drive the CLI correctly (JSON on stdout, env vars, the canonical workflow) live here.
const AGENT_HELP: &str = "\
OUTPUT
  Pass --json (global) for machine-readable JSON on stdout; stderr stays human-readable.
  stdout is the authoritative result. On failure the process exits non-zero and, in --json
  mode, prints a final object/event containing an \"error\" field. Account and developer
  commands add \"code\", \"message\", and when known \"hint\" and \"requestId\". Streaming
  commands (record, export) emit newline-delimited JSON (NDJSON) events. Run `cap guide --json`
  for the full machine-readable capability + schema manifest.

AUTH
  `cap upload` authenticates automatically by reusing the login Cap Desktop already stored — no
  key to copy when you are signed in there. Check with `cap auth status --json`. For headless/CI,
  create a CLI API key in the Cap dashboard under Settings -> Account and set it as CAP_API_KEY.

ENVIRONMENT
  CAP_API_KEY         Overrides auth (CLI API key from the Cap dashboard, Settings -> Account);
                      optional when signed into Cap Desktop.
  CAP_SERVER_URL      Cap server base URL; defaults to Cap Desktop's server, else https://cap.so.
  CAP_NO_MODIFY_PATH  Set to skip editing shell profiles during `cap desktop install-cli`.
  CAP_DESKTOP_FORCE_INSTALL
                      Force the web installer scripts to replace Cap Desktop before linking the CLI.

TYPICAL AGENT WORKFLOW
  cap doctor --json                          # verify permissions & capture readiness
  cap targets --json                         # discover screens/windows/cameras/mics
  cap record start --window <id> --window-only --detach --no-automations --json
  cap record stop --id <recordingId> --json  # finalize the .cap recording
  cap project validate <path.cap> --json     # confirm the recording is complete
  cap project inspect <path.cap> --json
  cap project effects --track zoomSegments --json
  cap project edit <path.cap> --changes-file edits.json --if-revision <revision> --json
  cap project frame <path.cap> --time 0 --output preview.png --json
  cap project frame <path.cap> --samples 9 --output overview.png --json
  cap export <path.cap> --output out.mp4 --json
  cap upload out.mp4 --json

LOCAL MCP
  cap mcp serve --studio   Enable local capture, editing and export for a trusted client.";

#[derive(Parser)]
#[command(
    name = "cap",
    version,
    about = "Cap screen recording from the command line",
    long_about = "Cap screen recording from the command line.\n\nDesigned to be driven by automation and AI agents: add --json to any command for \
machine-readable output. See the sections below for the JSON convention, environment variables, and \
the canonical record -> export -> upload workflow.",
    after_help = AGENT_HELP,
    after_long_help = AGENT_HELP
)]
struct Cli {
    #[arg(long, value_enum, global = true, default_value_t = CliLogLevel::Warn)]
    log_level: CliLogLevel,
    /// Emit machine-readable JSON to stdout (overrides each command's --format)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum CliLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl CliLogLevel {
    fn level_filter(self) -> LevelFilter {
        match self {
            Self::Trace => LevelFilter::TRACE,
            Self::Debug => LevelFilter::DEBUG,
            Self::Info => LevelFilter::INFO,
            Self::Warn => LevelFilter::WARN,
            Self::Error => LevelFilter::ERROR,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Export one or more '.cap' projects to video files
    Export(Export),
    /// Render an export preview frame
    ExportPreview(ExportPreview),
    #[command(about = "Inspect, edit, preview or validate a .cap project")]
    Project(ProjectArgs),
    /// Start a recording or list available capture targets and devices
    Record(RecordArgs),
    /// Capture a still screenshot of a screen or window
    Screenshot(screenshot::Screenshot),
    /// List recordings discovered in the desktop library (or a custom directory)
    Recordings(RecordingsArgs),
    /// Upload a recording or video file to your personal Cap library and get a shareable link.
    /// To upload to a Cap Infra developer app, use `cap developers videos upload`
    Upload(upload::UploadArgs),
    /// Update Cap Desktop and the bundled CLI
    Update(FormatArgs),
    /// Show how `cap upload` will authenticate (env key or Cap Desktop login)
    Auth(AuthArgs),
    /// Read and manage Caps in your personal library
    Caps(caps::CapsArgs),
    /// Read or update the authenticated Cap account
    Account(account::AccountArgs),
    /// Inspect Cap organizations, members, billing, and storage connections
    Organizations(organizations::OrganizationsArgs),
    /// Manage folders, spaces, and space membership
    Library(library::LibraryArgs),
    /// Read and manage account notifications
    Notifications(notifications::NotificationsArgs),
    /// Read organization, space, or Cap analytics
    Analytics(analytics::AnalyticsArgs),
    /// Manage Cap Infra developer apps: videos, transcripts, domains, keys, usage and credits
    Developers(developers::DevelopersArgs),
    /// Inspect or wait for asynchronous Cap operations
    Jobs(jobs::JobsArgs),
    /// Run Cap's local Model Context Protocol server
    Mcp(mcp::McpArgs),
    /// Install Cap integrations for one explicitly selected agent
    Agents(agents::AgentsArgs),
    /// List available capture targets and devices
    Targets(TargetsArgs),
    /// Report CLI environment and capture-readiness diagnostics
    Doctor(FormatArgs),
    /// Run end-to-end diagnostics that verify Cap works on this machine
    Selftest(selftest::SelftestArgs),
    /// Print CLI version and execution context
    Version(FormatArgs),
    /// Inspect or manage the desktop-installed `cap` shim
    Desktop(DesktopArgs),
    /// Print the machine-readable capability & JSON-schema manifest for agents
    Guide(FormatArgs),
    /// List automation rules shared with Cap Desktop
    Automations(AutomationsArgs),
    /// Generate shell completion scripts
    Completions(CompletionsArgs),
}

impl Commands {
    fn exit_after_success(&self) -> bool {
        // Selftest runs an export, so it shares export's teardown-crash
        // avoidance on Windows.
        matches!(
            self,
            Self::Export(_)
                | Self::ExportPreview(_)
                | Self::Selftest(_)
                | Self::Project(ProjectArgs {
                    command: ProjectCommands::Frame(_)
                })
        )
    }
}

impl Cli {
    #[cfg(target_os = "linux")]
    fn recording_worker_threads(
        &self,
        worker_override: Option<&std::ffi::OsStr>,
        available_parallelism: impl FnOnce() -> usize,
    ) -> Option<usize> {
        let Some(Commands::Record(record)) = &self.command else {
            return None;
        };
        let records_here = match &record.command {
            Some(RecordCommands::Start(start)) => !start.detach,
            Some(RecordCommands::SessionRun(_)) => true,
            None => !record.args.detach,
            _ => false,
        };
        // A busy recording can starve Stop and duration timers on a single worker.
        (records_here && worker_override.is_none() && available_parallelism() == 1).then_some(2)
    }

    fn exit_after_success(&self) -> bool {
        self.command
            .as_ref()
            .is_some_and(Commands::exit_after_success)
    }
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
struct RecordArgs {
    #[command(subcommand)]
    command: Option<RecordCommands>,

    #[command(flatten)]
    args: Box<RecordStart>,
}

#[derive(Subcommand)]
enum RecordCommands {
    /// Start a recording (use --detach to run in the background and stop later)
    Start(RecordStart),
    /// Stop a detached recording started with `cap record start --detach`
    Stop(record::RecordStopArgs),
    /// List active and recent detached recording sessions
    Status(FormatArgs),
    /// Internal: background worker for detached recordings (do not call directly)
    #[command(name = "__session-run", hide = true)]
    SessionRun(record::SessionRunArgs),
    /// List screens available for capturing
    Screens(FormatArgs),
    /// List windows available for capturing
    Windows(FormatArgs),
    /// List cameras available for capturing
    Cameras(FormatArgs),
    /// List microphones available for capturing
    Mics(FormatArgs),
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
struct TargetsArgs {
    #[command(subcommand)]
    command: Option<TargetCommands>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Subcommand)]
enum TargetCommands {
    /// List screens available for capturing
    Screens(FormatArgs),
    /// List windows available for capturing
    Windows(FormatArgs),
    /// List cameras available for capturing
    Cameras(FormatArgs),
    /// List microphones available for capturing
    Mics(FormatArgs),
}

#[derive(Args)]
struct FormatArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
}

#[derive(Args)]
struct ProjectArgs {
    #[command(subcommand)]
    command: ProjectCommands,
}

#[derive(Subcommand)]
enum ProjectCommands {
    #[command(about = "Find recorded clicks and positions on the edited timeline")]
    Activity(activity::ActivityArgs),
    #[command(about = "Copy a local image or audio asset into a Studio project")]
    Asset(asset::AssetArgs),
    #[command(about = "Discover editable properties, timeline tracks and example changes")]
    Effects(edit::EffectsArgs),
    #[command(about = "Preview or apply changes to a Studio project")]
    Edit(edit::EditArgs),
    #[command(about = "Restore the configuration from before the last project edit")]
    Undo(edit::UndoArgs),
    #[command(about = "Render an exact timeline frame or a contact sheet as a PNG")]
    Frame(frame::FrameArgs),
    /// Print project metadata and editor configuration
    Inspect(ProjectTarget),
    /// Verify a project's metadata and expected media files exist
    Validate(ProjectTarget),
    /// Read or write a project's editor configuration (project-config.json)
    Config(ProjectConfigArgs),
}

#[derive(Args)]
struct ProjectTarget {
    project_path: PathBuf,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Args)]
struct ProjectConfigArgs {
    #[command(subcommand)]
    command: ProjectConfigCommands,
}

#[derive(Subcommand)]
enum ProjectConfigCommands {
    /// Print the project's editor configuration as JSON
    Get(ProjectTarget),
    /// Replace the project's editor configuration from a full JSON document
    Set(ProjectConfigSet),
}

#[derive(Args)]
struct ProjectConfigSet {
    project_path: PathBuf,
    /// Full ProjectConfiguration as a JSON string (camelCase keys); omitted fields reset to defaults
    #[arg(long)]
    settings_json: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Args)]
struct RecordingsArgs {
    #[command(subcommand)]
    command: RecordingsCommands,
}

#[derive(Subcommand)]
enum RecordingsCommands {
    /// List '.cap' recordings discovered on disk
    List(RecordingsListArgs),
}

#[derive(Args)]
struct RecordingsListArgs {
    /// Directory to scan (defaults to the desktop recordings library)
    #[arg(long)]
    dir: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Args)]
struct DesktopArgs {
    #[command(subcommand)]
    command: DesktopCommands,
}

#[derive(Subcommand)]
enum DesktopCommands {
    /// Show whether the `cap` shim is installed and on PATH
    Status(FormatArgs),
    /// Install the `cap` shim onto your PATH
    InstallCli(FormatArgs),
    /// Remove the `cap` shim from your PATH
    UninstallCli(FormatArgs),
}

#[derive(Args)]
struct AuthArgs {
    #[command(subcommand)]
    command: AuthCommands,
}

#[derive(Subcommand)]
enum AuthCommands {
    /// Report whether a credential is available and where it comes from (never prints the secret)
    Status(FormatArgs),
    /// Authorize Cap CLI in the browser using PKCE
    Login(agent_auth::LoginArgs),
    /// Revoke and remove the Cap CLI credential
    Logout(agent_auth::LogoutArgs),
}

#[derive(Args)]
struct AutomationsArgs {
    #[command(subcommand)]
    command: AutomationsCommands,
}

#[derive(Subcommand)]
enum AutomationsCommands {
    /// List the automation rules configured in Cap Desktop
    List(FormatArgs),
}

#[derive(Args)]
struct CompletionsArgs {
    #[arg(value_enum)]
    shell: clap_complete::Shell,
}

fn main() {
    cap_enc_ffmpeg::isolated_self_test::run_child_or_register_host();

    #[cfg(target_os = "linux")]
    if let Some(threads) = cap_utils::linux_runtime::llvmpipe_thread_count() {
        // Mesa counts host CPUs inside containers; configure it before creating the CLI runtime.
        unsafe {
            std::env::set_var("LP_NUM_THREADS", threads.to_string());
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(config) = cap_utils::linux_package::bundled_alsa_config_path() {
        // The rpm's `cap` runs this binary directly; load Cap's ALSA pulse
        // plugin before any thread starts, as the desktop app does.
        unsafe {
            std::env::set_var("ALSA_CONFIG_PATH", config);
        }
    }

    #[cfg(windows)]
    {
        use windows::Win32::UI::HiDpi::{PROCESS_PER_MONITOR_DPI_AWARE, SetProcessDpiAwareness};

        let _ = unsafe { SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE) };
    }

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            if error.use_stderr() && args_request_json(std::env::args().skip(1)) {
                let _ = write_json(&usage_error_json(&error.render().to_string()));
            }
            error.exit();
        }
    };
    let json_mode = cli.json;
    let level_filter = cli.log_level.level_filter();

    let registry = tracing_subscriber::registry().with(tracing_subscriber::filter::filter_fn(
        // The binary crate is named `cap`, so its own spans/events have target `cap`/`cap::…`,
        // which a bare `cap_` prefix excludes — keep those alongside the `cap_*` library crates.
        (|v| {
            let target = v.target();
            target == "cap" || target.starts_with("cap::") || target.starts_with("cap_")
        }) as fn(&tracing::Metadata) -> bool,
    ));

    registry
        .with(level_filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(true)
                .with_target(true)
                .with_writer(stderr),
        )
        .init();

    let _diagnostic_guard = if std::env::var_os("CAP_DIAGNOSTIC_PARENT").is_some() {
        let (writer, guard) = tracing_appender::non_blocking(std::io::stderr());
        let queue_errors = writer.error_counter();
        cap_utils::operation_diagnostics::install_queue_loss_counter(move || {
            queue_errors.dropped_lines()
        });
        cap_utils::operation_diagnostics::install_sink(
            cap_utils::operation_diagnostics::AppInfo {
                flavor: "export_worker",
                version: env!("CARGO_PKG_VERSION"),
                source_revision: option_env!("CAP_BUILD_REVISION"),
                debug_build: cfg!(debug_assertions),
                source_dirty: option_env!("CAP_BUILD_DIRTY").map(|value| value == "true"),
            },
            move |bytes| {
                use std::io::Write;
                let _ = writer.clone().write_all(bytes);
            },
        );
        Some(guard)
    } else {
        None
    };

    let exit_after_success = cli.exit_after_success();

    // The self-test opens a window, which AppKit requires to live on the real
    // process main thread — so the main thread stays here to serve pattern
    // requests while the command itself runs on the runtime thread.
    let pattern_rx = matches!(cli.command, Some(Commands::Selftest(_)))
        .then(selftest::pattern::install_main_thread_runner);

    // Windows export exercises deep WGPU/MediaFoundation/FFmpeg stacks. Running the CLI runtime
    // on an explicitly large stack is what stopped the export worker from overflowing before
    // the first frame; keep the sidecar and desktop runtimes in sync.
    let runtime_thread = std::thread::Builder::new()
        .name("cap-cli-runtime".to_string())
        .stack_size(TOKIO_WORKER_THREAD_STACK_SIZE)
        .spawn(move || -> Result<(), CliFailure> {
            // serve_main_thread blocks the main thread until this shutdown
            // runs; a drop guard keeps that true on every exit path, including
            // the runtime failing to build and panics unwinding out of run().
            struct PatternShutdown;
            impl Drop for PatternShutdown {
                fn drop(&mut self) {
                    selftest::pattern::shutdown_main_thread_runner();
                }
            }
            let _pattern_shutdown = PatternShutdown;

            if _diagnostic_guard.is_none()
                && let Some(Commands::Agents(args)) = cli.command
            {
                return args.run(cli.json).map_err(CliFailure::from);
            }

            let mut builder = tokio::runtime::Builder::new_multi_thread();
            #[cfg(target_os = "linux")]
            if let Some(workers) = cli.recording_worker_threads(
                std::env::var_os("TOKIO_WORKER_THREADS").as_deref(),
                || std::thread::available_parallelism().map_or(1, usize::from),
            ) {
                builder.worker_threads(workers);
            }
            let runtime = builder
                .enable_all()
                .thread_stack_size(TOKIO_WORKER_THREAD_STACK_SIZE)
                .build()
                .map_err(|e| CliFailure::from(format!("Failed to build Tokio runtime: {e}")))?;

            if _diagnostic_guard.is_some() {
                drop(runtime.spawn(cap_utils::operation_diagnostics::run_checkpoints()));
            }
            #[cfg(windows)]
            let result = run_windows_command(&runtime, cli);
            #[cfg(not(windows))]
            let result = runtime.block_on(run(cli));
            #[cfg(windows)]
            if let Err(failure) = &result {
                record::terminate_if_studio_still_finishing(|| {
                    if json_mode && !JSON_WRITTEN.load(Ordering::SeqCst) {
                        failure.emit_json();
                    }
                    eprintln!("error: {}", failure.describe());
                });
            }
            drop(_diagnostic_guard);
            if exit_after_success && result.is_ok() {
                // Output is written: exit without the runtime teardown that crashes on Windows.
                #[cfg(not(windows))]
                let _ = stdout().flush();
                #[cfg(not(windows))]
                let _ = stderr().flush();
                exit_process(true, 0);
            }

            result
        });

    // A failed spawn means nothing will ever call shutdown_main_thread_runner, so the
    // pattern server below would block forever — bail out before serving.
    let runtime_thread = match runtime_thread {
        Ok(handle) => handle,
        Err(e) => {
            eprintln!("error: Failed to spawn CLI runtime thread: {e}");
            std::process::exit(1);
        }
    };

    if let Some(rx) = pattern_rx {
        selftest::pattern::serve_main_thread(rx);
    }

    // Surface failures as a clean, unquoted `error: ...` line on stderr (the default
    // `Result`-returning main prints `Error: "debug-quoted"`, which is noisy for humans and brittle
    // for agents scraping stderr). clap already exits 2 for usage/parse errors before we get here.
    let outcome = runtime_thread.join();

    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(failure)) => {
            if json_mode && !JSON_WRITTEN.load(Ordering::SeqCst) {
                failure.emit_json();
            }
            eprintln!("error: {}", failure.describe());
            exit_process(exit_after_success, record::failure_exit_code());
        }
        Err(_) => {
            eprintln!("error: CLI runtime thread panicked");
            std::process::exit(1);
        }
    }
}

enum CliFailure {
    Message(String),
    Api(Box<caps::AgentApiError>),
}

impl From<String> for CliFailure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<caps::AgentApiError> for CliFailure {
    fn from(error: caps::AgentApiError) -> Self {
        Self::Api(Box::new(error))
    }
}

impl CliFailure {
    fn describe(&self) -> String {
        match self {
            Self::Message(message) => message.clone(),
            Self::Api(error) => error.describe(),
        }
    }

    fn emit_json(&self) {
        match self {
            Self::Message(message) => caps::AgentApiError::from(message.clone()).emit_json(),
            Self::Api(error) => error.emit_json(),
        }
    }
}

#[cfg(windows)]
fn run_windows_command(runtime: &tokio::runtime::Runtime, cli: Cli) -> Result<(), CliFailure> {
    // Keep each root future in its own frame. Otherwise Windows commits stack for
    // unrelated commands while the recorder is starting.
    #[inline(never)]
    fn execute<F: Future>(
        runtime: &tokio::runtime::Runtime,
        build: impl FnOnce() -> F,
    ) -> F::Output {
        runtime.block_on(build())
    }

    let json = cli.json;
    let result = match cli.command {
        Some(Commands::Record(RecordArgs {
            command: Some(RecordCommands::Start(args)),
            ..
        })) => execute(runtime, || args.run(json)),
        Some(Commands::Record(RecordArgs {
            command: None,
            args,
        })) => execute(runtime, || args.run(json)),
        Some(Commands::Record(RecordArgs {
            command: Some(RecordCommands::SessionRun(args)),
            ..
        })) => execute(runtime, || args.run()),
        _ => return execute(runtime, || run(cli)),
    };
    result.map_err(CliFailure::from)
}

async fn run(cli: Cli) -> Result<(), CliFailure> {
    let json = cli.json;
    let Some(command) = cli.command else {
        return Ok(print_welcome(json)?);
    };

    let result: Result<(), String> = match command {
        Commands::Export(e) => e.run(json).await,
        Commands::ExportPreview(e) => e.run().await,
        Commands::Selftest(args) => args.run(json).await,
        Commands::Project(args) => args.run(json).await,
        Commands::Record(RecordArgs { command, args }) => match command {
            Some(RecordCommands::Start(args)) => args.run(json).await,
            Some(RecordCommands::Stop(args)) => args.run(json).await,
            Some(RecordCommands::Status(args)) => {
                let format = resolve_format(json, args.format);
                finish_json(format, record::status(format))
            }
            Some(RecordCommands::SessionRun(args)) => args.run().await,
            Some(RecordCommands::Screens(args)) => {
                let format = resolve_format(json, args.format);
                finish_json(format, targets::print_screens(format))
            }
            Some(RecordCommands::Windows(args)) => {
                let format = resolve_format(json, args.format);
                finish_json(format, targets::print_windows(format))
            }
            Some(RecordCommands::Cameras(args)) => {
                let format = resolve_format(json, args.format);
                finish_json(format, targets::print_cameras(format))
            }
            Some(RecordCommands::Mics(args)) => {
                let format = resolve_format(json, args.format);
                finish_json(format, targets::print_mics(format))
            }
            None => args.run(json).await,
        },
        Commands::Screenshot(s) => s.run(json).await,
        Commands::Recordings(args) => args.run(json),
        Commands::Upload(args) => args.run(json).await,
        Commands::Update(args) => {
            let format = resolve_format(json, args.format);
            finish_json(format, update::run(format))
        }
        Commands::Auth(args) => match args.command {
            AuthCommands::Status(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, credentials::status(format).await)
            }
            AuthCommands::Login(args) => args.run(json).await,
            AuthCommands::Logout(args) => args.run(json).await,
        },
        Commands::Caps(args) => args.run(json).await,
        Commands::Account(args) => return Ok(args.run(json).await?),
        Commands::Organizations(args) => return Ok(args.run(json).await?),
        Commands::Library(args) => return Ok(args.run(json).await?),
        Commands::Notifications(args) => return Ok(args.run(json).await?),
        Commands::Analytics(args) => return Ok(args.run(json).await?),
        Commands::Developers(args) => args.run(json).await,
        Commands::Jobs(args) => return Ok(args.run(json).await?),
        Commands::Mcp(args) => args.run().await,
        Commands::Agents(args) => args.run(json),
        Commands::Targets(args) => args.run(json),
        Commands::Doctor(args) => doctor::run_doctor(resolve_format(json, args.format)).await,
        Commands::Version(args) => {
            let format = resolve_format(json, args.format);
            finish_json(format, doctor::run_version(format))
        }
        Commands::Desktop(args) => args.run(json),
        Commands::Guide(args) => {
            let format = resolve_format(json, args.format);
            finish_json(format, guide::run(format))
        }
        Commands::Automations(args) => match args.command {
            AutomationsCommands::List(a) => {
                let format = resolve_format(json, a.format);
                finish_json(format, automation::list(format))
            }
        },
        Commands::Completions(args) => {
            args.run();
            Ok(())
        }
    };
    Ok(result?)
}

fn print_welcome(json: bool) -> Result<(), String> {
    if json {
        return write_json(&serde_json::json!({
            "name": "cap",
            "about": "Cap screen recording from the command line",
            "commands": ["record", "targets", "doctor", "guide", "upload"],
        }));
    }

    let ansi = stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let mut stdout = stdout();
    for line in WELCOME_LINES {
        for segment in *line {
            let (style, text) = *segment;
            if ansi && !text.is_empty() {
                write!(stdout, "{style}{text}{ANSI_RESET}").map_err(|e| e.to_string())?;
            } else {
                write!(stdout, "{text}").map_err(|e| e.to_string())?;
            }
        }
        writeln!(stdout).map_err(|e| e.to_string())?;
    }
    stdout.flush().map_err(|e| e.to_string())
}

/// `--json` is a global convenience that forces JSON regardless of a command's local `--format`
/// (which stays for back-compat). Either one selecting JSON wins.
pub fn resolve_format(global_json: bool, local: OutputFormat) -> OutputFormat {
    if global_json {
        OutputFormat::Json
    } else {
        local
    }
}

impl TargetsArgs {
    fn run(self, json: bool) -> Result<(), String> {
        let (format, result) = match self.command {
            Some(TargetCommands::Screens(args)) => {
                let format = resolve_format(json, args.format);
                (format, targets::print_screens(format))
            }
            Some(TargetCommands::Windows(args)) => {
                let format = resolve_format(json, args.format);
                (format, targets::print_windows(format))
            }
            Some(TargetCommands::Cameras(args)) => {
                let format = resolve_format(json, args.format);
                (format, targets::print_cameras(format))
            }
            Some(TargetCommands::Mics(args)) => {
                let format = resolve_format(json, args.format);
                (format, targets::print_mics(format))
            }
            None => {
                let format = resolve_format(json, self.format);
                (format, targets::print_all(format))
            }
        };
        finish_json(format, result)
    }
}

impl ProjectArgs {
    async fn run(self, json: bool) -> Result<(), String> {
        match self.command {
            ProjectCommands::Activity(args) => args.run(json),
            ProjectCommands::Asset(args) => args.run(json),
            ProjectCommands::Effects(args) => args.run(json),
            ProjectCommands::Edit(args) => args.run(json),
            ProjectCommands::Undo(args) => args.run(json),
            ProjectCommands::Frame(args) => args.run(json).await,
            // validate emits its own structured report (incl. JSON errors), so it is not wrapped.
            ProjectCommands::Validate(args) => {
                project::validate(args.project_path, resolve_format(json, args.format))
            }
            ProjectCommands::Inspect(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, project::inspect(args.project_path, format))
            }
            ProjectCommands::Config(ProjectConfigArgs { command }) => match command {
                ProjectConfigCommands::Get(args) => finish_json(
                    resolve_format(json, args.format),
                    project::config_get(args.project_path),
                ),
                ProjectConfigCommands::Set(args) => {
                    let format = resolve_format(json, args.format);
                    finish_json(
                        format,
                        project::config_set(args.project_path, &args.settings_json, format),
                    )
                }
            },
        }
    }
}

impl RecordingsArgs {
    fn run(self, json: bool) -> Result<(), String> {
        match self.command {
            RecordingsCommands::List(args) => {
                let format = resolve_format(json, args.format);
                finish_json(format, recordings::list(args.dir, format))
            }
        }
    }
}

impl DesktopArgs {
    fn run(self, json: bool) -> Result<(), String> {
        let (format, result) = match self.command {
            DesktopCommands::Status(args) => {
                let format = resolve_format(json, args.format);
                (
                    format,
                    emit_install_status(cap_cli_install::status(), format),
                )
            }
            DesktopCommands::InstallCli(args) => {
                let format = resolve_format(json, args.format);
                (
                    format,
                    emit_install_status(cap_cli_install::install(), format),
                )
            }
            DesktopCommands::UninstallCli(args) => {
                let format = resolve_format(json, args.format);
                (
                    format,
                    emit_install_status(cap_cli_install::uninstall(), format),
                )
            }
        };
        finish_json(format, result)
    }
}

/// When `--format json` is requested and a command fails before it could emit its own structured
/// output, write a machine-readable `{"error": "..."}` to stdout so agents do not have to scrape
/// the human-readable stderr line. The original `Err` still propagates for a non-zero exit code.
fn finish_json(format: OutputFormat, result: Result<(), String>) -> Result<(), String> {
    if format == OutputFormat::Json
        && let Err(message) = &result
    {
        let _ = write_json(&serde_json::json!({ "error": message }));
    }
    result
}

fn emit_install_status(
    status: Result<cap_cli_install::CliInstallStatus, String>,
    format: OutputFormat,
) -> Result<(), String> {
    let status = status?;
    match format {
        OutputFormat::Json => write_json(&status),
        OutputFormat::Text => {
            println!("install dir: {}", status.install_dir);
            println!("shim: {}", status.shim_path);
            println!("target: {}", status.target_path);
            println!("installed: {}", status.installed);
            println!("on PATH: {}", status.on_path);
            if let Some(conflict) = &status.conflict {
                println!("conflict: {conflict}");
            }
            if !status.on_path {
                if status.path_configured {
                    println!(
                        "PATH updated; restart your terminal or run: {}",
                        status.shell_command
                    );
                } else {
                    println!("add to PATH: {}", status.shell_command);
                }
            }
            Ok(())
        }
    }
}

impl CompletionsArgs {
    fn run(self) {
        let mut cmd = Cli::command();
        let name = cmd.get_name().to_string();
        clap_complete::generate(self.shell, &mut cmd, name, &mut stdout());
    }
}

pub fn mark_json_written() {
    JSON_WRITTEN.store(true, Ordering::SeqCst);
}

fn args_request_json(args: impl Iterator<Item = String>) -> bool {
    let mut format_value_next = false;
    for arg in args {
        if arg == "--" {
            return false;
        }
        if arg == "--json" || arg == "--format=json" || (format_value_next && arg == "json") {
            return true;
        }
        format_value_next = arg == "--format";
    }
    false
}

fn usage_error_json(rendered: &str) -> serde_json::Value {
    let mut lines = rendered.lines();
    let mut message = lines
        .next()
        .unwrap_or_default()
        .trim_start_matches("error: ")
        .to_string();
    if message.ends_with(':') {
        let listed = lines
            .by_ref()
            .take_while(|line| !line.trim().is_empty())
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" ");
        message = format!("{message} {listed}");
    }
    let rest = rendered.lines().map(str::trim);
    let hint = rest
        .clone()
        .find_map(|line| line.strip_prefix("tip: "))
        .or_else(|| rest.clone().find(|line| line.starts_with("Usage: ")))
        .unwrap_or("Run the command with --help to see its arguments.");
    serde_json::json!({
        "error": message,
        "code": "USAGE",
        "message": message,
        "hint": hint,
        "retryable": false,
    })
}

pub fn write_json<T: Serialize>(value: &T) -> Result<(), String> {
    mark_json_written();
    let mut stdout = stdout();
    serde_json::to_writer_pretty(&mut stdout, value).map_err(|e| e.to_string())?;
    writeln!(&mut stdout).map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())
}

pub fn write_json_line<T: Serialize>(value: &T) -> Result<(), String> {
    mark_json_written();
    let mut stdout = stdout();
    serde_json::to_writer(&mut stdout, value).map_err(|e| e.to_string())?;
    writeln!(&mut stdout).map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())
}

/// Ends the process with `code`. Once an export, preview or self-test has run
/// to its end (`finished_work`), Windows ends the process without running
/// module unload routines. Buffered output is flushed first, for at most
/// `EXIT_FLUSH_LIMIT`.
#[cfg(windows)]
fn exit_process(finished_work: bool, code: i32) -> ! {
    if finished_work {
        let (flushed, wait) = std::sync::mpsc::channel();
        let flush = std::thread::Builder::new()
            .name("cap-cli-exit-flush".to_string())
            .spawn(move || {
                let _ = stdout().flush();
                let _ = stderr().flush();
                flush_c_runtime_streams();
                let _ = flushed.send(());
            });
        if flush.is_ok() {
            let _ = wait.recv_timeout(EXIT_FLUSH_LIMIT);
        }
        unsafe {
            let _ = windows::Win32::System::Threading::TerminateProcess(
                windows::Win32::System::Threading::GetCurrentProcess(),
                code as u32,
            );
        }
    }
    std::process::exit(code)
}

#[cfg(windows)]
const EXIT_FLUSH_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(windows)]
const C_RUNTIMES: [&std::ffi::CStr; 2] = [c"msvcrt.dll", c"ucrtbase.dll"];

#[cfg(windows)]
unsafe extern "system" {
    fn GetModuleHandleA(name: *const u8) -> *mut std::ffi::c_void;
    fn GetProcAddress(module: *mut std::ffi::c_void, name: *const u8) -> *mut std::ffi::c_void;
}

/// A function of a C runtime the process has already loaded.
#[cfg(windows)]
fn c_runtime_function(
    runtime: &std::ffi::CStr,
    name: &std::ffi::CStr,
) -> Option<*mut std::ffi::c_void> {
    let function = unsafe {
        let module = GetModuleHandleA(runtime.as_ptr().cast());
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, name.as_ptr().cast())
    };
    (!function.is_null()).then_some(function)
}

/// The libraries in the process write through C runtimes that keep a
/// redirected stream in their own buffer until exit. Flushes them without
/// closing a stream or running an exit handler.
#[cfg(windows)]
fn flush_c_runtime_streams() {
    for runtime in C_RUNTIMES {
        if let Some(fflush) = c_runtime_function(runtime, c"fflush") {
            unsafe {
                std::mem::transmute::<
                    *mut std::ffi::c_void,
                    unsafe extern "C" fn(*mut std::ffi::c_void) -> i32,
                >(fflush)(std::ptr::null_mut());
            }
        }
    }
}

#[cfg(not(windows))]
#[inline(always)]
fn exit_process(_finished_work: bool, code: i32) -> ! {
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::{CliFailure, args_request_json, usage_error_json};

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_recording_workers_preserve_overrides_and_other_commands() {
        use clap::Parser;

        for args in [
            "record --screen 1",
            "record start --screen 1 --mode instant --duration 10",
            "record __session-run --session-id test --screen 1 --path test.cap",
        ] {
            let cli =
                super::Cli::try_parse_from(std::iter::once("cap").chain(args.split_whitespace()))
                    .unwrap();
            assert_eq!(cli.recording_worker_threads(None, || 1), Some(2), "{args}");
            for cores in [2, 8] {
                assert_eq!(cli.recording_worker_threads(None, || cores), None, "{args}");
            }
            for value in ["1", "2", "8", "0", "", "invalid"] {
                assert_eq!(
                    cli.recording_worker_threads(Some(value.as_ref()), || 1),
                    None,
                    "{args} with TOKIO_WORKER_THREADS={value}"
                );
            }
        }
        for args in [
            "record --screen 1 --detach",
            "record start --screen 1 --detach",
            "record stop --id test",
            "record status",
            "record screens",
            "version",
        ] {
            let cli =
                super::Cli::try_parse_from(std::iter::once("cap").chain(args.split_whitespace()))
                    .unwrap();
            assert_eq!(cli.recording_worker_threads(None, || 1), None, "{args}");
        }
    }

    #[cfg(windows)]
    const EXIT_CHILD_MODE: &str = "CAP_TEST_EXIT_CHILD_MODE";
    #[cfg(windows)]
    const THREAD_EXIT_MARK: &str = "[thread exit ran]";

    #[cfg(windows)]
    #[test]
    fn exit_child() {
        use std::io::Write;

        struct ThreadExit;
        impl Drop for ThreadExit {
            fn drop(&mut self) {
                let _ = std::io::stderr().write_all(THREAD_EXIT_MARK.as_bytes());
            }
        }
        thread_local! {
            static THREAD_EXIT: ThreadExit = const { ThreadExit };
        }

        let Ok(mode) = std::env::var(EXIT_CHILD_MODE) else {
            return;
        };
        THREAD_EXIT.with(|_| {});
        let _ = std::io::stdout().write_all(b"stdout tail");
        let _ = std::io::stderr().write_all(b"stderr tail");
        match mode.as_str() {
            "stuck" => write_through_c_runtime(c"msvcrt.dll", 1, &vec![b'x'; 8 << 20]),
            "ordinary" => {}
            _ => {
                for runtime in super::C_RUNTIMES {
                    let tail = format!("[{} tail]", runtime.to_string_lossy());
                    write_through_c_runtime(runtime, 2, tail.as_bytes());
                }
            }
        }
        if mode == "ended" {
            let _ = std::io::stdout().flush();
            unsafe {
                let _ = windows::Win32::System::Threading::TerminateProcess(
                    windows::Win32::System::Threading::GetCurrentProcess(),
                    37,
                );
            }
        }
        super::exit_process(mode != "ordinary", 37);
    }

    /// Writes `text` into a new buffered stream of `runtime` on `descriptor`.
    #[cfg(windows)]
    fn write_through_c_runtime(runtime: &std::ffi::CStr, descriptor: i32, text: &[u8]) {
        use std::ffi::c_void;
        const FULLY_BUFFERED: i32 = 0;
        let function = |name| super::c_runtime_function(runtime, name).unwrap();
        unsafe {
            let fdopen = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(i32, *const u8) -> *mut c_void,
            >(function(c"_fdopen"));
            let setvbuf = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(*mut c_void, *mut u8, i32, usize) -> i32,
            >(function(c"setvbuf"));
            let fwrite = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(*const u8, usize, usize, *mut c_void) -> usize,
            >(function(c"fwrite"));
            let stream = fdopen(descriptor, c"w".as_ptr().cast());
            assert!(!stream.is_null());
            let buffered = setvbuf(stream, std::ptr::null_mut(), FULLY_BUFFERED, 2 * text.len());
            assert_eq!(buffered, 0);
            assert_eq!(fwrite(text.as_ptr(), 1, text.len(), stream), text.len());
        }
    }

    #[cfg(windows)]
    fn exit_child_command(mode: &str) -> std::process::Command {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "tests::exit_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(EXIT_CHILD_MODE, mode);
        command
    }

    #[cfg(windows)]
    #[test]
    fn exit_after_finished_work_keeps_the_code_and_output_and_skips_thread_exit() {
        for (mode, runs_thread_exit, flushes_c_runtimes) in [
            ("finished", false, true),
            ("ordinary", true, false),
            ("ended", false, false),
        ] {
            let output = exit_child_command(mode).output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(37), "{mode}: {stderr}");
            assert!(stdout.ends_with("stdout tail"), "{mode}: {stdout}");
            assert!(stderr.contains("stderr tail"), "{mode}: {stderr}");
            assert_eq!(
                stderr.contains(THREAD_EXIT_MARK),
                runs_thread_exit,
                "{mode}: {stderr}"
            );
            if mode != "ordinary" {
                for runtime in super::C_RUNTIMES {
                    assert_eq!(
                        stderr.contains(&format!("[{} tail]", runtime.to_string_lossy())),
                        flushes_c_runtimes,
                        "{mode}: {stderr}"
                    );
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn exit_after_finished_work_ends_within_the_flush_limit_when_nothing_reads_the_output() {
        let started = std::time::Instant::now();
        let mut child = exit_child_command("stuck")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let give_up = super::EXIT_FLUSH_LIMIT + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > give_up {
                let _ = child.kill();
                panic!("the child was still running {give_up:?} after it started");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(37));
        assert!(
            started.elapsed() >= super::EXIT_FLUSH_LIMIT,
            "the flush was not held up, so the limit was not exercised: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn json_is_detected_from_the_raw_arguments() {
        let detect = |args: &[&str]| args_request_json(args.iter().map(|arg| arg.to_string()));
        assert!(detect(&["developers", "list", "--json"]));
        assert!(detect(&["--json", "developers", "list"]));
        assert!(detect(&["developers", "list", "--format", "json"]));
        assert!(detect(&["developers", "list", "--format=json"]));
        assert!(!detect(&["developers", "list"]));
        assert!(!detect(&["developers", "list", "--format", "text"]));
        assert!(!detect(&["developers", "get", "json"]));
        assert!(!detect(&["developers", "get", "--", "--json"]));
    }

    #[test]
    fn usage_errors_keep_the_missing_arguments_and_the_tip() {
        let missing = usage_error_json(
            "error: the following required arguments were not provided:\n  <VIDEO>\n\nUsage: cap developers videos get --json <APP> <VIDEO>\n\nFor more information, try '--help'.\n",
        );
        assert_eq!(missing["code"], "USAGE");
        assert_eq!(
            missing["message"],
            "the following required arguments were not provided: <VIDEO>"
        );
        assert_eq!(missing["error"], missing["message"]);
        assert_eq!(
            missing["hint"],
            "Usage: cap developers videos get --json <APP> <VIDEO>"
        );

        let unknown = usage_error_json(
            "error: unrecognized subcommand 'transcript'\n\n  tip: a similar subcommand exists: 'transcripts'\n\nUsage: cap developers [OPTIONS] <COMMAND>\n",
        );
        assert_eq!(unknown["message"], "unrecognized subcommand 'transcript'");
        assert_eq!(
            unknown["hint"],
            "a similar subcommand exists: 'transcripts'"
        );
    }

    #[test]
    fn plain_failures_get_a_code_and_typed_failures_keep_their_fields() {
        let json = |error: &crate::caps::AgentApiError| serde_json::to_value(error).unwrap();

        let coded = crate::caps::AgentApiError::from(
            "NOT_FOUND: Cap not found\nhint: check the id".to_string(),
        );
        assert_eq!(coded.code, "NOT_FOUND");
        assert_eq!(coded.message, "Cap not found");

        let plain = crate::caps::AgentApiError::from("Image must be a PNG or JPEG".to_string());
        assert_eq!(plain.code, "COMMAND_FAILED");
        assert_eq!(json(&plain)["retryable"], false);

        let url = crate::caps::AgentApiError::from(
            "Failed to open http://localhost: refused".to_string(),
        );
        assert_eq!(url.code, "COMMAND_FAILED");

        let typed = crate::caps::AgentApiError {
            code: "RATE_LIMITED".to_string(),
            message: "Too many requests. Try again later".to_string(),
            retryable: true,
            retry_after_ms: Some(60_000),
            request_id: Some("req_1".to_string()),
            ..Default::default()
        };
        let CliFailure::Api(carried) = CliFailure::from(typed) else {
            panic!("a typed error must stay typed");
        };
        let carried = json(&carried);
        assert_eq!(carried["retryable"], true);
        assert_eq!(carried["retryAfterMs"], 60_000);
        assert_eq!(carried["requestId"], "req_1");
    }
}
