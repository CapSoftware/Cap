# cap CLI

Cap screen recording, driven from the command line. The `cap` binary is built for automation and AI
coding agents (Claude Code, Codex, OpenCode, Cursor): every command speaks JSON, errors are
machine-readable, and recordings have an explicit start/stop lifecycle.

## Install

- **From Cap Desktop:** Settings → MCP & CLI → Install CLI (links the bundled binary onto your PATH).
- **Script:** `curl -fsSL https://cap.so/install-cli.sh | sh` (Windows PowerShell: `irm https://cap.so/install-cli.ps1 | iex`; Command Prompt: `curl.exe -fsSL https://cap.so/install-cli.cmd -o "%TEMP%\cap-install-cli.cmd" && "%TEMP%\cap-install-cli.cmd"`). If Cap Desktop is missing, the script downloads and installs it first.

The desktop app and the CLI share the same binary, so the CLI is always in sync with the installed app.

## Agent integration

A ready-made skill lives at [`skill/cap/SKILL.md`](./skill/cap/SKILL.md). For Codex, Claude Code, or Cursor,
install the skill and local MCP server together for exactly one current agent:

```sh
cap agents install --target <codex|claude|cursor> --component all --dry-run --json
cap agents install --target <codex|claude|cursor> --component all --yes --json
```

Use one concrete target in both commands. The installer writes the global Cap skill and merges a local
`cap mcp serve` entry without replacing unrelated agent configuration. Restart the agent after installation
so new sessions load both components. The skill persistently routes Cap tasks through MCP or CLI before
browser automation or computer-use tools, while command details remain authoritative in `cap guide --json`.

OpenCode and other shell-capable agents can use the CLI directly. Follow the agent setup documentation to
merge the documented local MCP entry for clients that support stdio MCP servers.

## The output convention (read this first)

- Pass `--json` (a global flag) to **any** command for machine-readable JSON on **stdout**. A command's
  own `--format json` works too; `--json` is the order-insensitive shortcut (`cap --json targets` and
  `cap targets --json` both work).
- **stdout** is the authoritative result. **stderr** is human-readable logs plus a final
  `error: <message>` line on failure.
- Failures exit **non-zero**. In `--json` mode a final object/event carries an `error` string field, so
  a single `"error" in obj` check detects failure across every command. clap usage/parse errors exit `2`.
- `record` and `export` stream **newline-delimited JSON (NDJSON)** events on stdout.
- Fetch the full machine-readable contract any time with **`cap guide --json`**.

## Authentication

`cap upload` authenticates automatically by **reusing the login Cap Desktop already stored** — if the
user is signed into the desktop app, there is no key to fetch or set. Check with `cap auth status --json`
(`{"authenticated":true,"source":"desktop","server":"…","userId":"…"}`); it never prints the secret.

For headless/CI (or to override), set `CAP_API_KEY` to a Cap auth key from Settings. The target server
is taken from `CAP_SERVER_URL`, else Cap Desktop's configured server, else `https://cap.so`.

## Environment variables

| Variable                    | Used by                                                                                                                      | Notes                                                                                 |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| `CAP_DISABLE_STORED_AUTH`   | Set to `1` to ignore saved logins and video grants and prevent credential changes. Only environment credentials can be used. |
| `CAP_API_KEY`               | `upload`                                                                                                                     | Overrides auth with a Cap auth key (Settings). Optional when signed into Cap Desktop. |
| `CAP_SERVER_URL`            | `upload`                                                                                                                     | Cap server base URL. Defaults to Cap Desktop's server, else `https://cap.so`.         |
| `CAP_NO_MODIFY_PATH`        | `desktop install-cli`                                                                                                        | Set to skip editing shell profiles / user PATH.                                       |
| `CAP_DESKTOP_FORCE_INSTALL` | `install-cli.sh`, `install-cli.ps1`                                                                                          | Force the installer script to replace Cap Desktop before linking the CLI.             |

## Record and edit with a local agent

Open **Settings → MCP & CLI** in Cap Desktop. Choose **Record**, **Edit** or **Record & edit**,
turn on your agent and restart it. Only give recording access to agents you trust with your screen,
camera and microphone. Editing can expose local files and video frames. Turn off the switch and
restart your agent to keep just the cloud tools.

For an unlisted client, select **Other agent → Set up**. Pick an access level and copy JSON, TOML
or the individual command and arguments. **Test server** verifies the bundled MCP server and its
tool list. Restart your client and list its tools to check the connection.

For manual stdio setup, run `cap mcp serve` with `--studio=capture` for recording,
`--studio=edit` for editing or `--studio` for both. All modes keep cloud tools available. With no
flag, only cloud tools are available. The installer accepts `--studio` on both commands above for
full local access. Local work needs no Cap login and respects OS device permissions.

| Task                                | Local MCP tools                                                           |
| ----------------------------------- | ------------------------------------------------------------------------- |
| Check permissions and find a target | `studio_doctor`, `studio_targets`, `studio_screenshot`                    |
| Record and finalize                 | `studio_record_start`, `studio_record_status`, `studio_record_stop`       |
| Find a project and plan cuts        | `studio_projects`, `studio_validate`, `studio_inspect`, `studio_activity` |
| Discover effects and edit           | `studio_effects`, `studio_asset`, `studio_edit`, `studio_undo`            |
| Check frames, render and share      | `studio_frame`, `studio_export`, `studio_export_status`, `studio_upload`  |

MCP uses absolute paths. Frame and screenshot calls return PNG images directly. Window recordings
use isolated capture and omit keyboard and cursor events. Screen recordings can include the cursor.
MCP skips desktop automations and sets a 600-second recording limit unless you set `duration_seconds`.
Collect the result with `studio_record_stop` even after the time limit. Exports that take more than
ten seconds return a running job. Use its `exportId` with `studio_export_status` on the same connection
until it returns `Completed`. Upload requires separate confirmation of the finished MP4.

### Record a covered window

```sh
cap doctor --json
cap targets windows --json
cap record start --window "$WINDOW_ID" --window-only --detach --duration 120 --no-automations --path demo.cap --json
cap record stop --id "$RECORDING_ID" --json
cap project validate demo.cap --json
```

Check `captureReady`, choose a window with `supportsWindowOnly`, then use its `id`. Keep the window
open and unminimized. Wait for `started` before the first action. Stop using the returned
`recordingId`. Check `recordingMetaExists` and `valid`. The recorder can run detached on any target.
For a window behind other apps, `--window-only` selects the isolated capture path. Wayland cannot
guarantee unattended window selection by ID. macOS trims eight points from each edge of normal-sized
isolated windows to remove rounded corners. Read the recorded dimensions from `project inspect`.

To record a region, pass `--screen "$SCREEN_ID" --area 80,100,1280,720`. Values are x, y, width and
height in logical units from the top left of that screen. Use `--camera-only --camera "$DEVICE_ID"`
for a camera recording. Microphone and system audio are opt-in. System audio can include other apps.

### Edit and inspect a frame

```sh
cap project inspect demo.cap --json
cap project activity demo.cap --json
cap project frame demo.cap --samples 9 --fps 30 --output overview.png --json
cap project effects --track zoomSegments --json
```

Use the revision returned by `inspect` to guard against concurrent changes. Close the desktop editor
before editing the project. The example below needs at least three seconds of footage.

```sh
changes='{"set":{"background":{"padding":8}},"append":{"zoomSegments":[{"start":1,"end":3,"amount":1.5,"mode":{"manual":{"x":0.65,"y":0.4}}}]}}'
cap project edit demo.cap --changes-json "$changes" --if-revision "$REVISION" --dry-run --json
cap project edit demo.cap --changes-json "$changes" --if-revision "$REVISION" --json
cap project frame demo.cap --frame 60 --fps 30 --resolution 1920x1080 --output check.png --json
cap export demo.cap --no-recovery --fps 30 --resolution 1920x1080 --output final.mp4 --json
```

Use `--enhance-screen` on both `project frame` and `export` to preview and render sharper screen detail.
The MCP option is `enhance_screen`. This setting only applies to the requested render.

Use `--cache-dir <DIR>` when you export the same project again after small edits. Cap keeps the encoded
MP4 segments in that folder and only encodes the ones that changed. The first export takes the usual time.

Use `--stdin` or `--changes-file edits.json` for longer edits. Cap applies `set`, `update`, `remove`,
then `append`. Objects merge and arrays replace. Use `set.timeline.segments` for cuts, clip order
and speed. Clips use source seconds. Output effects keep their timestamps after cuts. Adjust them
in the same edit. `cap project undo demo.cap --if-revision "$SAVED_REVISION" --json` restores the
previous configuration. It leaves imported assets in place.

Run `cap project effects --json` for examples and pass `--track` for details. Use
`cap project asset demo.cap logo.png --json` to copy an image or audio file into the project.
Use the returned path in a track. `project frame` accepts a zero-based frame index or `--time` in
seconds. Skim the whole edit with `--samples 9` or check a cut with `--frames 28,29,30,31`.
Both return a contact sheet of 2 to 16 frames. The JSON lists each tile's timing from left to right,
top to bottom. The optional `--source` view exposes footage before cuts and redactions. Studio projects
support editing. Completed Instant recordings support frame access and MP4 copying without render
options. MCP always skips recording repair. Use `--no-recovery` for the same behavior in the CLI.

On macOS, a foreground Studio `cap record start --duration <seconds> --json` without a camera also reports
`screenFrames` in its `stopped` event: frames shown on screen while recording (`displayed`), delivered by screen capture, handed to the
encoder and `written` to the file, and how many were lost in capture, before the encoder and in the encoder (which
includes frames the writer could not put on disk).

### Low disk space

`cap record` watches free space on the recording's drive, like Cap Desktop. It refuses to start when 512 MB or
less is free, and emits a `{"type":"storage","status":"low",...}` event when space runs low. Before saving
would no longer fit, it stops by itself, saves everything captured so far, emits `stopped` with
`"reason":"lowStorage"` and then an `error` event with `"code":"lowStorage"`, and exits `3`. The saved project
is complete: validate and export it as usual. A detached recording records the same in its session
(`storageLow`, `stopReason` in `cap record status`), and `cap record stop` reports it and exits `3`.

### Capture failures

When a Studio capture fails part way (for example the encoder stops), `cap record` recovers what was captured
until then, like opening the recording in Cap Desktop does, emits `stopped` with `"reason":"captureFailed"` and
an `error` event with `"code":"captureFailed"`, and exits `4`. `cap export` of a Studio project that an earlier
version left marked failed recovers it the same way before exporting.

## Commands

- `cap record start` / `record stop` / `record status` — record (foreground, or `--detach` for background) and manage sessions.
- `cap export` — render a `.cap` project to mp4/gif/mov. Here `--format` selects the **container**; use `--json` for machine-readable output.
- `cap screenshot` — capture a still of a screen/window (`--json` → `{path,width,height}`).
- `cap targets` (`screens`/`windows`/`cameras`/`mics`) — enumerate capture inputs.
- `cap project inspect` / `validate` / `config get|set` — inspect and edit `.cap` projects.
- `cap recordings list` — list `.cap` recordings across Desktop's current, default, and previously used storage folders. Use `--dir <path>` to list only that directory.
- `cap upload` — upload a `.cap` project or video file and get a shareable link.
- `cap update` — download and install the latest Cap Desktop bundle, then repair the `cap` shim.
- `cap doctor` / `version` / `guide` — diagnostics, version info, and the agent capability manifest.
- `cap automations list` — list the automation rules configured in Cap Desktop that the CLI honors.
- `cap desktop status|install-cli|uninstall-cli` — manage the `cap` shim on PATH.
- `cap completions <shell>` — shell completion scripts (bash/zsh/fish/powershell).

## Automations

Automations are `trigger → (conditions) → actions` rules authored in Cap Desktop (Settings →
Automations) and persisted to its store. Because the CLI shares that store (and the `cap-automation`
engine), it runs the same rules automatically after `cap screenshot`, a `cap record` finish, and
`cap upload` — e.g. "on screenshot, save a copy to `~/Shots` and POST a webhook". Clipboard, OCR,
notification, and open-editor actions are desktop-only and are skipped on the CLI; everything else
(save, export, upload, run command, webhook, reveal, apply preset, delete) runs. Inspect the active
rules with `cap automations list --json`. Pass `--no-automations` to skip them on a recording or screenshot.

Run `cap --help` or `cap <command> --help` for full flag documentation.
