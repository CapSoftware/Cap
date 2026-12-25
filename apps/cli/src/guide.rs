use serde::Serialize;

use crate::{OutputFormat, write_json};

const GUIDE_SCHEMA_VERSION: u32 = 3;

/// Machine-readable capability + schema manifest. `cap guide --json` is the single document an agent
/// can fetch to learn the output convention, env vars, exit codes, and the per-command output shape
/// without reverse-engineering each command by running it. `schemaVersion` versions this contract.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Guide {
    schema_version: u32,
    binary: &'static str,
    version: &'static str,
    description: &'static str,
    output_convention: OutputConvention,
    env: Vec<EnvVar>,
    exit_codes: Vec<ExitCode>,
    commands: Vec<CommandDoc>,
    notes: Vec<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutputConvention {
    json_flag: &'static str,
    stdout: &'static str,
    stderr: &'static str,
    errors: &'static str,
    streaming: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvVar {
    name: &'static str,
    required: bool,
    used_by: &'static str,
    description: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExitCode {
    code: i32,
    meaning: &'static str,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum OutputMode {
    /// A single JSON object on stdout when `--json`/`--format json` is set.
    SingleJson,
    /// Newline-delimited JSON events streamed to stdout.
    Ndjson,
    /// Always emits a single JSON object (no text mode).
    AlwaysJson,
    /// Human text only; no JSON form.
    TextOnly,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandDoc {
    command: &'static str,
    summary: &'static str,
    output_mode: OutputMode,
    /// For NDJSON streams: the set of `type` tag values emitted.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    event_tags: &'static [&'static str],
    requires_tty: bool,
    requires_duration: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<&'static str>,
}

const fn cmd(
    command: &'static str,
    summary: &'static str,
    output_mode: OutputMode,
    event_tags: &'static [&'static str],
) -> CommandDoc {
    CommandDoc {
        command,
        summary,
        output_mode,
        event_tags,
        requires_tty: false,
        requires_duration: false,
        notes: None,
    }
}

fn build() -> Guide {
    Guide {
        schema_version: GUIDE_SCHEMA_VERSION,
        binary: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        description: "Record, edit, inspect frames and share videos from the command line. Add --json to any command \
                      for machine-readable output.",
        output_convention: OutputConvention {
            json_flag: "--json (global) or a command's --format json",
            stdout: "Authoritative result. JSON when --json/--format json is set.",
            stderr: "Human-readable logs and the final `error: <message>` line on failure.",
            errors: "Failures exit non-zero. In JSON mode a final object/event carries an \"error\" \
                     string field. clap usage/parse errors exit 2.",
            streaming: "record and export emit newline-delimited JSON (NDJSON) events on stdout.",
        },
        env: vec![
            EnvVar {
                name: "CAP_API_KEY",
                required: false,
                used_by: "upload, auth, caps, mcp",
                description: "Overrides auth (create a CLI API key in the Cap dashboard under Settings -> Account, or use a legacy desktop key). Optional when signed into Cap Desktop, which the CLI reuses automatically.",
            },
            EnvVar {
                name: "CAP_SERVER_URL",
                required: false,
                used_by: "upload, auth login, caps, mcp",
                description: "Cap server base URL. Defaults to https://cap.so.",
            },
            EnvVar {
                name: "CAP_AGENT_TOKEN",
                required: false,
                used_by: "caps, mcp",
                description: "Overrides the OS-stored Cap agent credential for headless use. Mint one in the Cap dashboard under Settings -> Account.",
            },
            EnvVar {
                name: "CAP_NO_MODIFY_PATH",
                required: false,
                used_by: "desktop install-cli",
                description: "Set to skip editing shell profiles / user PATH during install.",
            },
            EnvVar {
                name: "CAP_DESKTOP_FORCE_INSTALL",
                required: false,
                used_by: "install-cli.sh, install-cli.ps1, update",
                description: "Force the installer scripts to replace Cap Desktop before linking the CLI.",
            },
        ],
        exit_codes: vec![
            ExitCode {
                code: 0,
                meaning: "Success, or a diagnostic/report ran (inspect `ok`/`valid`/`captureReady`).",
            },
            ExitCode {
                code: 1,
                meaning: "Runtime failure. See the JSON `error` field or the stderr `error:` line.",
            },
            ExitCode {
                code: 2,
                meaning: "Usage / argument parse error (from clap).",
            },
            ExitCode {
                code: 3,
                meaning: "Recording refused or stopped early because its drive is almost full. A `stopped` event with reason `lowStorage` before the error means everything captured was saved and the project is complete.",
            },
            ExitCode {
                code: 4,
                meaning: "Studio recording stopped early because capture failed (for example the encoder stopped). A `stopped` event with reason `captureFailed` before the error means what was captured until then was recovered and the project is complete.",
            },
        ],
        commands: vec![
            cmd(
                "doctor",
                "Environment + capture-readiness diagnostics. Exits 0 even when checks fail; branch on `ok`/`captureReady`.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "targets",
                "List screens, windows, cameras and mics. Use screen or window id, camera deviceId and mic name. Check supportsWindowOnly and screen logicalSize.",
                OutputMode::SingleJson,
                &[],
            ),
            CommandDoc {
                requires_duration: false,
                notes: Some(
                    "The `started` then `stopped` sequence applies to the foreground run. With `--detach` the stream emits only `started` (or `error`) and returns immediately with recordingId+pid; the `stopped` event is delivered by `cap record stop`. Low disk space: start is refused (exit 3) at 512 MB free or less; `storage` (status low/ok, availableBytes, recordingBytes, reservedBytes) reports when free space runs low; before saving would no longer fit the recording stops by itself, saves, emits `stopped` with reason `lowStorage`, then `error` with code `lowStorage`, and exits 3. Detached sessions show `storageLow` and `stopReason` in `record status`. When a Studio capture fails part way, the recording recovers what was captured, emits `stopped` with reason `captureFailed`, then `error` with code `captureFailed`, and exits 4.",
                ),
                ..cmd(
                    "record start",
                    "Record a screen, a logical --area x,y,width,height on that screen, a window, or --camera-only with --camera. Use --window <id> --window-only to isolate a covered window without capturing cursor or keyboard. --no-keyboard and --no-automations skip keyboard events and desktop rules. Check recordingMetaExists on stop. See notes for --detach and low disk space.",
                    OutputMode::Ndjson,
                    &["started", "storage", "stopped", "error"],
                )
            },
            cmd(
                "record stop",
                "Finalize a detached recording by recordingId (or --path). Exits 3 after `stopped` with reason `lowStorage` when the recording stopped itself for low disk space, or 4 after reason `captureFailed`.",
                OutputMode::Ndjson,
                &["stopped", "error"],
            ),
            cmd(
                "record status",
                "List active detached recording sessions.",
                OutputMode::SingleJson,
                &[],
            ),
            CommandDoc {
                notes: Some(
                    "EXCEPTION: export NDJSON uses PascalCase `type` tags and snake_case fields \
                     (rendered_count, total_frames) for desktop compatibility. --format selects the \
                     CONTAINER (mp4/gif/mov), NOT output mode; use --json for machine-readable output. Pass several projects to export them in one run; each is written to '<project name>.<ext>' inside the output directory. --tracks screen,camera,microphone,system-audio (or all) writes the recorded tracks as separate files that follow the edit into the --output folder; Completed.path is that folder.",
                ),
                ..cmd(
                    "export",
                    "Render one or more .cap projects to video files. Use --no-recovery to require completed recordings and skip repairs.",
                    OutputMode::Ndjson,
                    &[
                        "Progress",
                        "Completed",
                        "Error",
                        "FileStarted",
                        "FileFailed",
                        "BatchCompleted",
                    ],
                )
            },
            cmd(
                "export-preview",
                "Render a still frame from a .cap project at a given timestamp. JSON emits jpeg_base64 plus frame metadata.",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "screenshot",
                "Capture a window, screen or logical screen --area x,y,width,height. Pass --no-automations to skip desktop rules. JSON emits {path,width,height}.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "upload",
                "Upload a .cap project or video file to your personal Cap library; returns a shareable link. Authenticates via Cap Desktop's login or CAP_API_KEY. To upload to a Cap Infra developer app use `developers videos upload`.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "update",
                "Download and install the latest Cap Desktop bundle, then repair the `cap` shim.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "auth status",
                "Report credential presence and verify Cap CLI agent credentials with the configured server.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "auth login|logout",
                "Authorize with browser approval and PKCE, or revoke the OS-stored Cap agent credential.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps list|get|context|status",
                "Read the authenticated Cap library. `get` is lightweight; `context` includes content and activity.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps wait",
                "Wait for existing transcript or AI processing with backoff. Never starts processing.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps transcript|download",
                "Stream a transcript or video to a temporary file and atomically rename it to --output.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps process|transcript-replace|transcript-import",
                "Explicitly start owner-authorized processing, replace a transcript with optimistic revision checking, or import the first transcript of a Cap from cues you already have.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps import loom",
                "Start a durable Loom import. Optional owner and space assignment provide a retry-safe per-row primitive for migration batches.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps duplicate|delete|password",
                "Run confirmed Cap lifecycle operations or securely set and clear Cap passwords. Duplicate and delete can be observed with jobs wait.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps unlock",
                "Securely unlock a password-protected Cap with an interactive prompt or --password-stdin; stores only a short-lived access grant.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "caps comments|reactions|update|sharing",
                "Create idempotent feedback or change an owner Cap title or visibility. Capabilities remain server-enforced.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "account get|update|image|referrals|sign-out-all",
                "Read and manage the authenticated Cap profile, image, default organization, referral provider handoff, and active sessions. Image files and global sign-out require confirmed CLI commands.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "organizations list|get|members|invites",
                "Inspect organizations, membership, invitations, billing state, and storage integrations.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "organizations create|update|icon|shareable-icon|settings|invite|member|domain|delete",
                "Manage organization lifecycle, branding, preferences, email-delivered or link-only invitations, roles, membership, Pro seats, custom domains, and durable deletion jobs.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "organizations billing get|checkout|portal",
                "Inspect billing or create a confirmed browser handoff for Cap Pro checkout and the billing portal.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "organizations storage list|s3|provider|google-drive",
                "Inspect and manage S3 or Google Drive storage. S3 credentials are accepted only by secure CLI input; Google OAuth uses a browser handoff.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "library folders|spaces",
                "List and manage folders, spaces, public collection pages and logos, sharing locations, and space membership.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "notifications list|preferences|read",
                "Read notifications, update notification preferences, or mark notifications read.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "analytics get",
                "Read organization, space, or Cap analytics for a bounded time range.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "developers list|get|create|update|delete|usage|domains|keys|auto-top-up|credits|videos|transcripts|transactions",
                "Manage Cap Infra developer apps: videos, transcripts, usage, credit history, domains, credentials, auto top-up, and credit checkout. `developers videos upload <app> <file> --wait` uploads a local video and returns it once it is ready, with its status, playback id and playback, share and embed links. `developers videos get|wait|list` read the same fields later. `developers transcripts create <app> --file <path>|--url <url> --wait` turns audio or video into text, and `developers transcripts text` prints it. Audio with no speech completes with empty text and is billed for its length. `developers usage <app>` shows stored minutes, the credit balance and whether uploads are allowed. Transcripts spend the app's credits, uploads are free and their storage is billed daily, and both need confirmation. Delete and rotate commands take --dry-run. In JSON mode a failure prints one object with error, code, message, and when known hint, requestId and the id being waited on. New credentials are returned only by confirmed CLI commands.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "jobs get|wait",
                "Inspect or wait for asynchronous Cap operations without starting new work.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "mcp serve",
                "Run a stdio MCP server with protocol-only stdout. Add --studio for authorized local capture, frame inspection, editing, export and confirmed MP4 upload. Local tools work without a login.",
                OutputMode::TextOnly,
                &[],
            ),
            cmd(
                "agents install",
                "Preview or install for one agent. Use --studio with --component mcp or all to enable local recording and editing for a trusted agent.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "recordings list",
                "List .cap recordings in the desktop library (or --dir).",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "project inspect",
                "Read revision, durationSeconds, Studio sources with dimensions and timing, and effective editor config. `meta` is RecordingMeta (snake_case passthrough).",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "project validate",
                "Verify a project's metadata + media files exist. Exits non-zero when invalid.",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "project activity",
                "List click-down times, source positions and track availability after cuts and speed changes. Filter output seconds with --from and --to. Use nextOffset with --offset and --limit (1–500).",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "project effects",
                "List Studio settings and edit examples. Pass --track <name> for details, including background wallpapers and audioSegments music.",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "project asset",
                "Copy a local image or audio file into a Studio project. Use project asset <project.cap> <source> [--kind image|audio]. Returns a project-relative path and media properties.",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "project edit",
                "Apply set, update, remove and append to a Studio project with --changes-json, --changes-file or --stdin. Guard with --if-revision from project inspect. Use --dry-run to preview the resulting config without saving.",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "project undo",
                "Restore the configuration before the last project edit. Pass --if-revision with the saved revision. Supports --dry-run. Imported assets remain.",
                OutputMode::AlwaysJson,
                &[],
            ),
            cmd(
                "project frame",
                "Render a PNG to a new --output file. Choose --frame <zero-based index> or --time <seconds>. For a contact sheet, pass --samples <2–16> or --frames 0,29,30,31. Match --fps and --resolution to export. Returns frame, time, fps, totalFrames, dimensions, sourceTime and transition details. --source reveals original footage before cuts and redactions.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "project config get|set",
                "Read/replace a project's editor configuration (project-config.json).",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "version",
                "CLI version + execution context (distribution, bundled binaries).",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "desktop status|install-cli|uninstall-cli",
                "Inspect or manage the `cap` shim on PATH.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "automations list",
                "List the automation rules configured in Cap Desktop (Settings > Automations) that the CLI honors after screenshot/record/upload.",
                OutputMode::SingleJson,
                &[],
            ),
            cmd(
                "completions",
                "Print a shell completion script for bash/zsh/fish/powershell.",
                OutputMode::TextOnly,
                &[],
            ),
        ],
        notes: vec![
            "Wrapper JSON keys are camelCase. Shapes shared with the desktop (RecordingMeta, \
             ProjectConfiguration, export NDJSON) preserve their original field casing.",
            "`cap completions <shell>` prints a shell completion script.",
            "Recording without --duration requires either --detach or an interactive terminal.",
            "Keep isolated windows open and unminimized. Window-only capture omits cursor events. System audio can include other apps. Wayland requires user selection and cannot guarantee a specific window ID.",
            "Edit completed Studio projects. Clip times are source seconds. Most effects use edited seconds and keep their timestamps when clips change. Recheck effects and redactions with project frame before sharing.",
            "Automations authored in Cap Desktop run automatically after `cap screenshot`, `cap record` \
             finishes, and `cap upload`. Clipboard/OCR/notification/editor actions are desktop-only and \
             are skipped on the CLI. List them with `cap automations list`.",
            "Cap library reads and waits never start transcription, AI generation, or other paid processing.",
            "Use secure CLI commands for passwords, S3 credentials, account or organization images, and new developer credentials. Studio tools can return authorized local previews as PNGs.",
            "Developer video uploads and transcripts read a local file path and send it straight to Cap storage. Signed upload URLs stay inside the CLI and are never printed or returned by MCP.",
        ],
    }
}

pub fn run(format: OutputFormat) -> Result<(), String> {
    let guide = build();
    match format {
        OutputFormat::Json => write_json(&guide),
        OutputFormat::Text => {
            println!(
                "{} {} — agent capability manifest",
                guide.binary, guide.version
            );
            println!("\n{}", guide.description);
            println!("\nOutput: {}", guide.output_convention.stdout);
            println!("Errors: {}", guide.output_convention.errors);
            println!("\nEnvironment:");
            for env in &guide.env {
                let req = if env.required { "required" } else { "optional" };
                println!(
                    "  {} ({req}, {}): {}",
                    env.name, env.used_by, env.description
                );
            }
            println!("\nCommands:");
            for command in &guide.commands {
                println!("  {} — {}", command.command, command.summary);
            }
            println!("\nRun `cap guide --json` for the full machine-readable manifest.");
            Ok(())
        }
    }
}
