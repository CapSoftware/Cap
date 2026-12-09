use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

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

struct Launcher {
    command: String,
    appimage: bool,
}

impl Launcher {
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

    fn args(&self, studio: bool) -> Vec<&'static str> {
        let mut args = Vec::with_capacity(4);
        if self.appimage {
            args.push("--cap-cli");
        }
        args.extend(["mcp", "serve"]);
        if studio {
            args.push("--studio");
        }
        args
    }
}

#[derive(Clone, Copy)]
enum Change {
    Install(bool),
    LocalAccess(bool),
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

    pub fn status(self) -> Result<bool, String> {
        let existing = read_config(&self.path()?)?;
        let launcher = Launcher::bundled()?;
        let plan = self.plan(existing.as_deref(), Change::Install(false), Some(&launcher))?;
        Ok(plan.args.contains(&"--studio"))
    }

    pub fn set_enabled(self, enabled: bool) -> Result<(), String> {
        self.configure(&self.path()?, enabled, &Launcher::bundled()?)
    }

    fn configure(self, path: &Path, enabled: bool, launcher: &Launcher) -> Result<(), String> {
        let existing = read_config(path)?;
        let plan = self.plan(
            existing.as_deref(),
            Change::LocalAccess(enabled),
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
        let shim = Launcher {
            command: "cap".into(),
            appimage: false,
        };
        let choose = |current: Option<(&str, Vec<&str>)>| {
            let (previous, active) = match current {
                None => (&shim, false),
                Some((command, args)) => {
                    let launcher = if command == shim.command {
                        &shim
                    } else {
                        bundled.filter(|l| command == l.command).ok_or(CONFLICT)?
                    };
                    let active = args == launcher.args(true);
                    if !active && args != launcher.args(false) {
                        return Err(CONFLICT.to_owned());
                    }
                    (launcher, active)
                }
            };
            let (launcher, studio) = match change {
                Change::Install(true) => (bundled.unwrap_or(previous), true),
                Change::Install(false) => (previous, active),
                Change::LocalAccess(false) if !active => {
                    return Err("Local access is already off. Refresh agent settings.".into());
                }
                Change::LocalAccess(enabled) => {
                    (bundled.ok_or("Bundled CLI is unavailable")?, enabled)
                }
            };
            Ok((launcher.command.clone(), launcher.args(studio)))
        };

        if self == Self::Codex {
            let text =
                std::str::from_utf8(existing.unwrap_or_default()).map_err(|e| e.to_string())?;
            let mut document = text
                .parse::<DocumentMut>()
                .map_err(|_| "Could not parse the Codex configuration")?;
            if !document.contains_key("mcp_servers") {
                document["mcp_servers"] = Item::Table(Table::new());
            }
            let servers = document["mcp_servers"]
                .as_table_like_mut()
                .ok_or("mcp_servers must be a TOML table")?;
            let current = servers
                .get("cap")
                .map(|entry| {
                    if entry.get("url").is_some()
                        || entry
                            .get("enabled")
                            .is_some_and(|v| v.as_bool() != Some(true))
                    {
                        return Err(CONFLICT);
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
                    Ok((command, args))
                })
                .transpose()?;
            let (command, args) = choose(current)?;
            if !servers.contains_key("cap") {
                servers.insert("cap", Item::Table(Table::new()));
            }
            let entry = servers
                .get_mut("cap")
                .and_then(Item::as_table_like_mut)
                .ok_or(CONFLICT)?;
            entry.insert("command", value(&command));
            let mut array = Array::new();
            for arg in &args {
                array.push(*arg);
            }
            entry.insert("args", value(array));
            Ok(Plan {
                content: document.to_string().into_bytes(),
                command,
                args,
            })
        } else {
            let mut document: Value = match existing {
                None => json!({}),
                Some(raw) => serde_json::from_slice(raw)
                    .map_err(|_| "Could not parse the agent's JSON configuration")?,
            };
            let servers = document
                .as_object_mut()
                .ok_or("MCP configuration must be a JSON object")?
                .entry("mcpServers")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or("mcpServers must be a JSON object")?;
            let current = servers
                .get("cap")
                .map(|entry| {
                    if entry.get("url").is_some()
                        || entry.get("type").is_some_and(|v| v != "stdio")
                        || entry.get("disabled").is_some_and(|v| v != false)
                    {
                        return Err(CONFLICT);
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
                    Ok((command, args))
                })
                .transpose()?;
            let (command, args) = choose(current)?;
            let entry = servers.entry("cap").or_insert_with(|| json!({}));
            entry["command"] = json!(command);
            entry["args"] = json!(args);
            let content = serde_json::to_vec_pretty(&document).map_err(|e| e.to_string())?;
            Ok(Plan {
                content,
                command,
                args,
            })
        }
    }
}

fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

fn read_config_file(path: &Path) -> Result<Option<(Vec<u8>, fs::Permissions)>, String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(e)),
        Ok(meta) if !meta.is_file() => {
            Err("The agent configuration must be a regular file.".into())
        }
        Ok(meta) => Ok(Some((
            fs::read(path).map_err(io_error)?,
            meta.permissions(),
        ))),
    }
}

pub fn read_config(path: &Path) -> Result<Option<Vec<u8>>, String> {
    Ok(read_config_file(path)?.map(|(bytes, _)| bytes))
}

pub fn write_config(path: &Path, expected: Option<&[u8]>, content: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("Missing agent config folder")?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
    file.write_all(content).map_err(io_error)?;
    file.as_file().sync_all().map_err(io_error)?;
    let current = read_config_file(path)?;
    if current.as_ref().map(|(bytes, _)| bytes.as_slice()) != expected {
        return Err("Your agent changed its settings. Try again.".into());
    }
    if let Some((_, permissions)) = current {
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
                target.configure(&path, true, &bundled).unwrap();
                let first = fs::read(&path).unwrap();
                let update = target
                    .plan(Some(&first), Change::Install(false), Some(&bundled))
                    .unwrap();
                assert_eq!(update.command, bundled.command);
                assert_eq!(update.args, bundled.args(true));
                assert_eq!(update.content, first);
                target.configure(&path, false, &bundled).unwrap();
                let second = fs::read(&path).unwrap();
                let disabled = target
                    .plan(Some(&second), Change::Install(false), Some(&bundled))
                    .unwrap();
                assert_eq!(disabled.command, bundled.command);
                assert_eq!(disabled.args, bundled.args(false));
                target.configure(&path, true, &bundled).unwrap();
                assert_eq!(fs::read(&path).unwrap(), first);
            }
        }
    }

    #[test]
    fn cli_studio_installs_use_the_bundle_and_support_inline_codex_tables() {
        let launcher = launcher(true);
        let inline = b"mcp_servers = { other = { command = 'other' } }";
        let plan = Target::Codex
            .plan(Some(inline), Change::Install(true), Some(&launcher))
            .unwrap();
        assert_eq!(plan.command, launcher.command);
        assert_eq!(plan.args, launcher.args(true));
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
                Change::LocalAccess(false),
                Some(&launcher),
            )
            .unwrap();
        assert_eq!(disabled.args, launcher.args(false));
    }

    #[test]
    fn desktop_upgrade_preserves_client_settings_and_other_servers() {
        let bundled = launcher(false);
        let original = br#"{ "other": 123, "mcpServers": { "custom": {"command": "helper"}, "cap": {"type": "stdio", "command": "cap", "args": ["mcp", "serve"], "env": {"A": "B"}} } }"#;
        let plan = Target::Claude
            .plan(Some(original), Change::LocalAccess(true), Some(&bundled))
            .unwrap();
        let parsed: Value = serde_json::from_slice(&plan.content).unwrap();
        assert_eq!(parsed["other"], 123);
        assert_eq!(parsed["mcpServers"]["custom"]["command"], "helper");
        assert_eq!(parsed["mcpServers"]["cap"]["env"]["A"], "B");
        assert_eq!(parsed["mcpServers"]["cap"]["command"], bundled.command);
        assert_eq!(
            parsed["mcpServers"]["cap"]["args"],
            json!(bundled.args(true))
        );
        let toml = b"# keep\n[mcp_servers.other]\ncommand = 'other'\n[mcp_servers.cap]\ncommand = 'cap'\nargs = ['mcp', 'serve']\nstartup_timeout_sec = 40\n";
        let plan = Target::Codex
            .plan(Some(toml), Change::LocalAccess(true), Some(&bundled))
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
            assert!(target.configure(&path, true, &launcher(false)).is_err());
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
            .configure(&path, true, &launcher(false))
            .unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        symlink(&path, &link).unwrap();
        let preview = read_config(&path).unwrap();
        assert!(read_config(&link).is_err());
        assert!(write_config(&link, preview.as_deref(), b"replacement").is_err());
        assert!(
            Target::Codex
                .configure(&link, false, &launcher(false))
                .is_err()
        );
        assert!(link.is_symlink());
        assert!(fs::read_to_string(path).unwrap().contains("--studio"));
    }
}
