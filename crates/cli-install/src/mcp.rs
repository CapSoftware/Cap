mod probe;
mod protection;

use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Cloud,
    Capture,
    Edit,
    All,
}

#[derive(Clone, Debug)]
pub struct ManualConfig {
    pub command: String,
    pub args: Vec<&'static str>,
    pub json: String,
    pub toml: String,
}

impl ManualConfig {
    pub fn bundled(access: Access) -> Result<Self, String> {
        super::require_user_profile()?;
        Self::for_launcher(Launcher::bundled()?, access)
    }

    fn for_launcher(launcher: Launcher, access: Access) -> Result<Self, String> {
        let args = launcher.args(access);
        let command = launcher.command;
        let json = ClientConfig::parse(Target::Claude, None)?.render(&command, &args)?;
        let toml = ClientConfig::parse(Target::Codex, None)?.render(&command, &args)?;
        Ok(Self {
            command,
            args,
            json,
            toml,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Codex,
    Claude,
    Cursor,
}

pub struct Plan {
    pub content: Vec<u8>,
    pub command: String,
    pub args: Vec<&'static str>,
}

#[derive(Clone)]
struct Launcher {
    command: String,
    appimage: bool,
}

impl Launcher {
    fn shim() -> Self {
        Self {
            command: "cap".into(),
            appimage: false,
        }
    }

    fn bundled() -> Result<Self, String> {
        let path = super::target_path()?;
        if !path.is_file() {
            return Err("Cap's bundled CLI is missing. Reinstall Cap to connect an agent.".into());
        }
        #[cfg(windows)]
        let command = super::windows_command_path(&path);
        #[cfg(not(windows))]
        let command = path
            .to_str()
            .ok_or("The Cap path must be valid UTF-8")?
            .to_owned();
        #[cfg(unix)]
        let appimage = super::appimage::current_path().as_ref() == Some(&path);
        #[cfg(windows)]
        let appimage = false;
        Ok(Self { command, appimage })
    }

    fn args(&self, access: Access) -> Vec<&'static str> {
        let mut args = Vec::with_capacity(4);
        if self.appimage {
            args.push("--cap-cli");
        }
        args.extend(["mcp", "serve"]);
        match access {
            Access::Cloud => {}
            Access::Capture => args.push("--studio=capture"),
            Access::Edit => args.push("--studio=edit"),
            Access::All => args.push("--studio"),
        }
        args
    }

    fn access(&self, args: &[&str]) -> Result<Access, String> {
        let base = self.args(Access::Cloud);
        match args.strip_prefix(base.as_slice()) {
            Some([]) => Ok(Access::Cloud),
            Some(["--studio=capture"]) => Ok(Access::Capture),
            Some(["--studio=edit"]) => Ok(Access::Edit),
            Some(["--studio" | "--studio=all"]) => Ok(Access::All),
            _ => Err(CONFLICT.into()),
        }
    }
}

#[derive(Clone, Copy)]
enum Change {
    Install(bool),
    SetAccess(Access),
}

pub const CONFLICT: &str =
    "An incompatible MCP server named 'cap' already exists. Check your agent's configuration.";

impl Target {
    pub const ALL: [Self; 3] = [Self::Codex, Self::Claude, Self::Cursor];

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::Cursor => "Cursor",
        }
    }

    pub fn path(self) -> Result<PathBuf, String> {
        let home = super::home_dir()?;
        Ok(match self {
            Self::Codex => std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"))
                .join("config.toml"),
            Self::Claude => home.join(".claude.json"),
            Self::Cursor => home.join(".cursor/mcp.json"),
        })
    }

    pub fn install_plan(self, existing: Option<&[u8]>, studio: bool) -> Result<Plan, String> {
        self.plan(
            existing,
            Change::Install(studio),
            Launcher::bundled().ok().as_ref(),
        )
    }

    pub fn configured(self) -> Result<Option<Access>, String> {
        self.configured_at(&self.path()?, Launcher::bundled().ok().as_ref())
    }

    fn configured_at(
        self,
        path: &Path,
        bundled: Option<&Launcher>,
    ) -> Result<Option<Access>, String> {
        let existing = read_config(path)?;
        let config = ClientConfig::parse(self, existing.as_deref())?;
        let current = config.current(bundled)?;
        Ok(current.map(|(_, access)| access))
    }

    pub fn set_access(self, access: Access) -> Result<(), String> {
        self.configure(&self.path()?, access, &Launcher::bundled()?)
    }

    fn configure(self, path: &Path, access: Access, launcher: &Launcher) -> Result<(), String> {
        let existing = read_config(path)?;
        let plan = self.plan(
            existing.as_deref(),
            Change::SetAccess(access),
            Some(launcher),
        )?;
        if existing.as_deref() == Some(&plan.content) {
            return Ok(());
        }
        write_config(path, existing.as_deref(), &plan.content)
    }

    fn plan(
        self,
        existing: Option<&[u8]>,
        change: Change,
        bundled: Option<&Launcher>,
    ) -> Result<Plan, String> {
        let config = ClientConfig::parse(self, existing)?;
        let current = config.current(bundled)?;
        let (launcher, access) = match change {
            Change::Install(false) => current.unwrap_or_else(|| (Launcher::shim(), Access::Cloud)),
            Change::Install(true) => (bundled.cloned().unwrap_or_else(Launcher::shim), Access::All),
            Change::SetAccess(access) => {
                (bundled.ok_or("Bundled CLI is unavailable")?.clone(), access)
            }
        };
        let args = launcher.args(access);
        let command = launcher.command;
        let content = config.render(&command, &args)?.into_bytes();
        Ok(Plan {
            content,
            command,
            args,
        })
    }
}

enum ClientConfig {
    Toml(Box<DocumentMut>),
    Json(Value),
}

impl ClientConfig {
    fn parse(target: Target, existing: Option<&[u8]>) -> Result<Self, String> {
        if target == Target::Codex {
            let text =
                std::str::from_utf8(existing.unwrap_or_default()).map_err(|e| e.to_string())?;
            let document = text
                .parse::<DocumentMut>()
                .map_err(|_| "Could not parse the Codex configuration")?;
            Ok(Self::Toml(Box::new(document)))
        } else {
            let document = match existing {
                None => json!({}),
                Some(raw) => serde_json::from_slice(raw)
                    .map_err(|_| "Could not parse the agent's JSON configuration")?,
            };
            Ok(Self::Json(document))
        }
    }

    fn current(&self, bundled: Option<&Launcher>) -> Result<Option<(Launcher, Access)>, String> {
        let (command, args) = match self {
            Self::Toml(document) => {
                let Some(servers) = document.get("mcp_servers") else {
                    return Ok(None);
                };
                let servers = servers
                    .as_table_like()
                    .ok_or("mcp_servers must be a TOML table")?;
                let Some(entry) = servers.get("cap") else {
                    return Ok(None);
                };
                if entry.get("url").is_some()
                    || entry
                        .get("enabled")
                        .is_some_and(|v| v.as_bool() != Some(true))
                {
                    return Err(CONFLICT.into());
                }
                let command = entry
                    .get("command")
                    .and_then(Item::as_str)
                    .ok_or(CONFLICT)?;
                let args = entry
                    .get("args")
                    .and_then(Item::as_array)
                    .ok_or(CONFLICT)?
                    .iter()
                    .map(toml_edit::Value::as_str)
                    .collect::<Option<Vec<_>>>()
                    .ok_or(CONFLICT)?;
                (command, args)
            }
            Self::Json(document) => {
                let root = document
                    .as_object()
                    .ok_or("MCP configuration must be a JSON object")?;
                let Some(servers) = root.get("mcpServers") else {
                    return Ok(None);
                };
                let servers = servers
                    .as_object()
                    .ok_or("mcpServers must be a JSON object")?;
                let Some(entry) = servers.get("cap") else {
                    return Ok(None);
                };
                if entry.get("url").is_some()
                    || entry.get("type").is_some_and(|v| v != "stdio")
                    || entry.get("disabled").is_some_and(|v| v != false)
                {
                    return Err(CONFLICT.into());
                }
                let command = entry
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or(CONFLICT)?;
                let args = entry
                    .get("args")
                    .and_then(Value::as_array)
                    .ok_or(CONFLICT)?
                    .iter()
                    .map(Value::as_str)
                    .collect::<Option<Vec<_>>>()
                    .ok_or(CONFLICT)?;
                (command, args)
            }
        };
        let launcher = if command == "cap" {
            Launcher::shim()
        } else {
            bundled
                .filter(|l| command == l.command)
                .ok_or(CONFLICT)?
                .clone()
        };
        let access = launcher.access(&args)?;
        Ok(Some((launcher, access)))
    }

    fn render(self, command: &str, args: &[&str]) -> Result<String, String> {
        match self {
            Self::Toml(mut document) => {
                if !document.contains_key("mcp_servers") {
                    let mut servers = Table::new();
                    servers.set_implicit(true);
                    document["mcp_servers"] = Item::Table(servers);
                }
                let servers = document["mcp_servers"]
                    .as_table_like_mut()
                    .ok_or("mcp_servers must be a TOML table")?;
                if !servers.contains_key("cap") {
                    servers.insert("cap", Item::Table(Table::new()));
                }
                let entry = servers
                    .get_mut("cap")
                    .and_then(Item::as_table_like_mut)
                    .ok_or(CONFLICT)?;
                entry.insert("command", value(command));
                entry.insert("args", value(args.iter().copied().collect::<Array>()));
                Ok(document.to_string())
            }
            Self::Json(mut document) => {
                let servers = document
                    .as_object_mut()
                    .ok_or("MCP configuration must be a JSON object")?
                    .entry("mcpServers")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or("mcpServers must be a JSON object")?;
                let entry = servers.entry("cap").or_insert_with(|| json!({}));
                entry["command"] = json!(command);
                entry["args"] = json!(args);
                serde_json::to_string_pretty(&document).map_err(|e| e.to_string())
            }
        }
    }
}

fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

fn read_config_file(path: &Path) -> Result<Option<(Vec<u8>, fs::File)>, String> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err("The agent configuration must be a regular file.".into());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io_error)?;
    Ok(Some((bytes, file)))
}

pub fn read_config(path: &Path) -> Result<Option<Vec<u8>>, String> {
    Ok(read_config_file(path)?.map(|(bytes, _)| bytes))
}

fn verify_config(
    path: &Path,
    expected: Option<&[u8]>,
    staged: &fs::File,
) -> Result<Option<fs::Permissions>, String> {
    let current = read_config_file(path)?;
    if current.as_ref().map(|(bytes, _)| bytes.as_slice()) != expected {
        return Err("Your agent changed its settings. Try again.".into());
    }
    let original = current.as_ref().map(|(_, file)| file);
    protection::check(staged, original).map_err(io_error)?;
    original
        .map(|file| file.metadata().map(|meta| meta.permissions()))
        .transpose()
        .map_err(io_error)
}

pub fn write_config(path: &Path, expected: Option<&[u8]>, content: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("Missing agent config folder")?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
    // An inherited ACL may grant read access even to a mode 0600 file.
    let permissions = verify_config(path, expected, file.as_file())?;
    file.write_all(content).map_err(io_error)?;
    file.as_file().sync_all().map_err(io_error)?;
    if verify_config(path, expected, file.as_file())? != permissions {
        return Err("Your agent changed its settings. Try again.".into());
    }
    if let Some(permissions) = permissions {
        file.as_file()
            .set_permissions(permissions)
            .map_err(io_error)?;
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    }
    .map_err(|e| io_error(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher(appimage: bool) -> Launcher {
        Launcher {
            command: if appimage {
                "/Apps/Cap Recorder.AppImage"
            } else {
                "/Apps/Cap Recorder/cap-cli"
            }
            .into(),
            appimage,
        }
    }

    #[test]
    fn isolated_profile_refuses_agent_and_shell_configuration() {
        const CHILD: &str = "CAP_TEST_ISOLATED_HOME";
        if let Some(home) = std::env::var_os(CHILD) {
            let home = PathBuf::from(home);
            assert_eq!(crate::app_data_override(), Some(home.join("profile")));
            assert_eq!(
                crate::recordings_override(),
                Some(home.join("profile/recordings"))
            );
            let reason = crate::require_user_profile().unwrap_err();
            for target in Target::ALL {
                assert_eq!(target.path().unwrap_err(), reason);
                assert_eq!(target.configured().unwrap_err(), reason);
                assert_eq!(target.set_access(Access::All).unwrap_err(), reason);
            }
            assert_eq!(ManualConfig::bundled(Access::All).unwrap_err(), reason);
            assert_eq!(crate::status().err().as_deref(), Some(reason));
            assert_eq!(crate::install().err().as_deref(), Some(reason));
            assert_eq!(crate::uninstall().err().as_deref(), Some(reason));
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mcp::tests::isolated_profile_refuses_agent_and_shell_configuration",
            ])
            .env(CHILD, home.path())
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("CODEX_HOME", home.path().join("external-codex"))
            .env("CAP_GPUI_APP_DATA_DIR", home.path().join("profile"))
            .env_remove("CAP_GPUI_RECORDINGS_DIR")
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn cloud_and_local_installs_are_idempotent_and_preserve_desktop_access() {
        for target in Target::ALL {
            for appimage in [false, true] {
                let bundled = launcher(appimage);
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("client/config");
                let cloud = target.install_plan(None, false).unwrap();
                assert_eq!(cloud.command, "cap");
                assert_eq!(cloud.args, ["mcp", "serve"]);
                assert_eq!(
                    target
                        .install_plan(Some(&cloud.content), false)
                        .unwrap()
                        .content,
                    cloud.content
                );
                let studio = target.install_plan(Some(&cloud.content), true).unwrap();
                assert_eq!(studio.args, ["mcp", "serve", "--studio"]);
                assert_eq!(
                    target
                        .install_plan(Some(&studio.content), false)
                        .unwrap()
                        .content,
                    studio.content
                );
                target.configure(&path, Access::All, &bundled).unwrap();
                let first = fs::read(&path).unwrap();
                let update = target
                    .plan(Some(&first), Change::Install(false), Some(&bundled))
                    .unwrap();
                assert_eq!(update.command, bundled.command);
                assert_eq!(update.args, bundled.args(Access::All));
                assert_eq!(update.content, first);
                target.configure(&path, Access::Cloud, &bundled).unwrap();
                let second = fs::read(&path).unwrap();
                let disabled = target
                    .plan(Some(&second), Change::Install(false), Some(&bundled))
                    .unwrap();
                assert_eq!(disabled.command, bundled.command);
                assert_eq!(disabled.args, bundled.args(Access::Cloud));
                target.configure(&path, Access::All, &bundled).unwrap();
                assert_eq!(fs::read(&path).unwrap(), first);
            }
        }
    }

    #[test]
    fn checking_missing_entries_is_read_only_and_cloud_is_explicit() {
        assert_eq!(Access::default(), Access::Cloud);
        let bundled = launcher(false);
        for target in Target::ALL {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("config");
            assert_eq!(target.configured_at(&path, Some(&bundled)).unwrap(), None);
            assert!(!path.exists());
            let other = if target == Target::Codex {
                "[mcp_servers.other]\ncommand = 'other'\n"
            } else {
                r#"{"mcpServers":{"other":{"command":"other"}}}"#
            };
            fs::write(&path, other).unwrap();
            assert_eq!(target.configured_at(&path, Some(&bundled)).unwrap(), None);
            assert_eq!(fs::read_to_string(&path).unwrap(), other);
            target.configure(&path, Access::Cloud, &bundled).unwrap();
            assert_eq!(
                target.configured_at(&path, Some(&bundled)).unwrap(),
                Some(Access::Cloud)
            );
        }
    }

    #[test]
    fn granular_access_survives_reinstall_until_explicitly_changed() {
        for target in Target::ALL {
            for appimage in [false, true] {
                let bundled = launcher(appimage);
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("config");
                for access in [Access::Capture, Access::Edit, Access::All, Access::Cloud] {
                    target.configure(&path, access, &bundled).unwrap();
                    assert_eq!(
                        target.configured_at(&path, Some(&bundled)).unwrap(),
                        Some(access)
                    );
                    let before = fs::read(&path).unwrap();
                    let install = target
                        .plan(Some(&before), Change::Install(false), Some(&bundled))
                        .unwrap();
                    assert_eq!(install.content, before);
                    assert_eq!(install.args, bundled.args(access));
                    let upgrade = target
                        .plan(Some(&before), Change::Install(true), Some(&bundled))
                        .unwrap();
                    assert_eq!(upgrade.args, bundled.args(Access::All));
                }
            }
        }
    }

    #[test]
    fn manual_config_round_trips_escaped_paths_and_exact_studio_flags() {
        for (command, appimage) in [
            (r#"C:\Program Files\Cap\cap-cli.exe"#, false),
            (r#"/Apps/Cap "β" Recorder's.AppImage"#, true),
        ] {
            let bundled = Launcher {
                command: command.into(),
                appimage,
            };
            for (access, flag) in [
                (Access::Cloud, None),
                (Access::Capture, Some("--studio=capture")),
                (Access::Edit, Some("--studio=edit")),
                (Access::All, Some("--studio")),
            ] {
                let manual = ManualConfig::for_launcher(bundled.clone(), access).unwrap();
                let mut expected = if appimage {
                    vec!["--cap-cli", "mcp", "serve"]
                } else {
                    vec!["mcp", "serve"]
                };
                expected.extend(flag);
                assert_eq!(manual.command, command);
                assert_eq!(manual.args, expected);
                let parsed: Value = serde_json::from_str(&manual.json).unwrap();
                assert_eq!(
                    parsed,
                    json!({"mcpServers":{"cap":{"command":command,"args":expected}}})
                );
                assert!(manual.toml.starts_with("[mcp_servers.cap]\n"));
                let document: DocumentMut = manual.toml.parse().unwrap();
                let entry = &document["mcp_servers"]["cap"];
                assert_eq!(entry["command"].as_str(), Some(command));
                let args = entry["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(toml_edit::Value::as_str)
                    .collect::<Option<Vec<_>>>()
                    .unwrap();
                assert_eq!(args, expected);
            }
        }
    }

    #[test]
    fn explicit_all_is_allowed_and_extra_or_unknown_flags_conflict() {
        let shim = Launcher::shim();
        assert_eq!(
            shim.access(&["mcp", "serve", "--studio=all"]).unwrap(),
            Access::All
        );
        assert_eq!(
            shim.access(&["mcp", "serve", "--studio=edit"]).unwrap(),
            Access::Edit
        );
        for args in [
            &["mcp", "serve", "--studio=unknown"][..],
            &["mcp", "serve", "--studio=edit", "--studio=capture"],
            &["--cap-cli", "mcp", "serve", "--studio"],
            &["mcp", "serve", "--studio", "--custom"],
        ] {
            assert_eq!(shim.access(args).unwrap_err(), CONFLICT);
        }
        assert_eq!(
            launcher(true).access(&["mcp", "serve"]).unwrap_err(),
            CONFLICT
        );
    }

    #[test]
    fn cli_studio_installs_use_the_bundle_and_support_inline_codex_tables() {
        let launcher = launcher(true);
        let inline = b"mcp_servers = { other = { command = 'other' } }";
        let plan = Target::Codex
            .plan(Some(inline), Change::Install(true), Some(&launcher))
            .unwrap();
        assert_eq!(plan.command, launcher.command);
        assert_eq!(plan.args, launcher.args(Access::All));
        let text = std::str::from_utf8(&plan.content).unwrap();
        let document: DocumentMut = text.parse().unwrap();
        assert_eq!(
            document["mcp_servers"]["other"]["command"].as_str(),
            Some("other")
        );
        assert_eq!(
            document["mcp_servers"]["cap"]["command"].as_str(),
            Some(launcher.command.as_str())
        );
        let disabled = Target::Codex
            .plan(
                Some(&plan.content),
                Change::SetAccess(Access::Cloud),
                Some(&launcher),
            )
            .unwrap();
        assert_eq!(disabled.args, launcher.args(Access::Cloud));
    }

    #[test]
    fn desktop_upgrade_preserves_client_settings_and_other_servers() {
        let bundled = launcher(false);
        let original = br#"{ "other": 123, "mcpServers": { "custom": {"command": "helper"}, "cap": {"type": "stdio", "command": "cap", "args": ["mcp", "serve"], "env": {"A": "B"}} } }"#;
        let plan = Target::Claude
            .plan(
                Some(original),
                Change::SetAccess(Access::All),
                Some(&bundled),
            )
            .unwrap();
        let parsed: Value = serde_json::from_slice(&plan.content).unwrap();
        assert_eq!(parsed["other"], 123);
        assert_eq!(parsed["mcpServers"]["custom"]["command"], "helper");
        assert_eq!(parsed["mcpServers"]["cap"]["env"]["A"], "B");
        assert_eq!(parsed["mcpServers"]["cap"]["command"], bundled.command);
        assert_eq!(
            parsed["mcpServers"]["cap"]["args"],
            json!(bundled.args(Access::All))
        );
        let toml = b"# keep\n[mcp_servers.other]\ncommand = 'other'\n[mcp_servers.cap]\ncommand = 'cap'\nargs = ['mcp', 'serve']\nstartup_timeout_sec = 40\n";
        let plan = Target::Codex
            .plan(Some(toml), Change::SetAccess(Access::All), Some(&bundled))
            .unwrap();
        let text = std::str::from_utf8(&plan.content).unwrap();
        assert!(text.starts_with("# keep\n[mcp_servers.other]\ncommand = 'other'"));
        assert!(text.contains("startup_timeout_sec = 40"));
        assert!(text.contains("--studio"));
    }

    #[test]
    fn malformed_configs_and_custom_or_disabled_servers_are_never_overwritten() {
        for (target, input) in [
            (Target::Claude, "{broken"),
            (
                Target::Cursor,
                r#"{"mcpServers":{"cap":{"command":"node","args":["mcp","serve"]}}}"#,
            ),
            (
                Target::Claude,
                r#"{"mcpServers":{"cap":{"command":"cap","args":["mcp","serve",42]}}}"#,
            ),
            (Target::Codex, "mcp_servers = 3"),
            (
                Target::Codex,
                "[mcp_servers.cap]\ncommand='cap'\nargs=['mcp','serve']\nenabled=false",
            ),
            (
                Target::Codex,
                "[mcp_servers.cap]\ncommand='cap'\nargs=['mcp','serve','--extra']",
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("config");
            fs::write(&path, input).unwrap();
            assert!(
                target
                    .configure(&path, Access::All, &launcher(false))
                    .is_err()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), input);
        }
    }

    #[test]
    fn a_stale_config_preview_cannot_overwrite_another_change() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config");
        let preview = read_config(&path).unwrap();
        fs::write(&path, b"created by another client").unwrap();
        assert!(write_config(&path, preview.as_deref(), b"ours").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"created by another client");

        let preview = read_config(&path).unwrap();
        fs::write(&path, b"edited after the preview").unwrap();
        assert!(write_config(&path, preview.as_deref(), b"ours").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"edited after the preview");
        fs::remove_file(&path).unwrap();
        assert!(write_config(&path, preview.as_deref(), b"ours").is_err());
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn desktop_setup_keeps_files_private_and_does_not_replace_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config");
        let link = directory.path().join("link");
        Target::Codex
            .configure(&path, Access::All, &launcher(false))
            .unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        symlink(&path, &link).unwrap();
        let preview = read_config(&path).unwrap();
        assert!(read_config(&link).is_err());
        assert!(write_config(&link, preview.as_deref(), b"replacement").is_err());
        assert!(
            Target::Codex
                .configure(&link, Access::Cloud, &launcher(false))
                .is_err()
        );
        assert!(link.is_symlink());
        assert!(fs::read_to_string(path).unwrap().contains("--studio"));
    }
}
