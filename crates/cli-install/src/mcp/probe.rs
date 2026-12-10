use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::{Value, json};

use super::{Access, ManualConfig};

const PROTOCOL: &str = "2025-03-26";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

impl Access {
    pub fn test_server(self) -> Result<(), String> {
        let config = ManualConfig::bundled(self)?;
        if !Path::new(&config.command).is_absolute() {
            return Err("The bundled Cap command must have an absolute path.".into());
        }
        let mut command = Command::new(config.command);
        command
            .args(config.args)
            .env_remove("CAP_AGENT_TOKEN")
            .env_remove("CAP_API_KEY")
            .env("CAP_DISABLE_STORED_AUTH", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start the Cap MCP server. {e}"))?;
        let result = probe_child(self, &mut child);
        let _ = child.kill();
        child
            .wait()
            .map_err(|e| format!("Could not close the Cap MCP server. {e}"))?;
        result
    }
}

fn probe_child(access: Access, child: &mut Child) -> Result<(), String> {
    let stdin = child.stdin.take().ok_or("Missing MCP input pipe.")?;
    let stdout = child.stdout.take().ok_or("Missing MCP output pipe.")?;
    let (send, receive) = mpsc::sync_channel(1);
    let _reader = thread::Builder::new()
        .name("cap-mcp-probe".into())
        .spawn(move || {
            let _ = send.send(handshake(access, stdout, stdin));
        })
        .map_err(|e| format!("Could not test the Cap MCP server. {e}"))?;
    receive.recv_timeout(TIMEOUT).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => "The Cap MCP server did not respond within 10 seconds.",
        mpsc::RecvTimeoutError::Disconnected => "The Cap MCP server test was interrupted.",
    })?
}

fn handshake(access: Access, stdout: impl Read, mut stdin: impl Write) -> Result<(), String> {
    let mut replies = BufReader::new(stdout.take(MAX_BYTES));
    let mut send = |message: Value| {
        writeln!(stdin, "{message}")
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("Could not send a request to the Cap MCP server. {e}"))
    };
    send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "cap-desktop", "version": env!("CARGO_PKG_VERSION")}
        }
    }))?;
    let init = response(&mut replies, 1)?;
    if init["serverInfo"]["name"] != "cap"
        || init["protocolVersion"] != PROTOCOL
        || !init["capabilities"]["tools"].is_object()
    {
        return Err(
            "The bundled server did not identify itself as a compatible Cap MCP server.".into(),
        );
    }
    send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))?;
    send(json!({"jsonrpc":"2.0", "id":2, "method":"tools/list", "params":{}}))?;
    validate_tools(access, &response(&mut replies, 2)?)
}

fn response(input: &mut impl BufRead, id: u32) -> Result<Value, String> {
    let mut line = String::new();
    input
        .read_line(&mut line)
        .map_err(|e| format!("Could not read the MCP response. {e}"))?;
    if !line.ends_with('\n') {
        return Err("The Cap MCP response was incomplete or too large.".into());
    }
    let mut message: Value =
        serde_json::from_str(&line).map_err(|_| "Invalid Cap MCP response.")?;
    if message["jsonrpc"] != "2.0"
        || message["id"] != id
        || message.get("error").is_some()
        || !message["result"].is_object()
    {
        return Err("The Cap MCP server did not return the expected response.".into());
    }
    Ok(message["result"].take())
}

fn expected_studio_tools(access: Access) -> BTreeSet<&'static str> {
    let mut names = BTreeSet::new();
    if access != Access::Cloud {
        names.extend(["studio_doctor", "studio_validate"]);
    }
    if matches!(access, Access::Capture | Access::All) {
        names.extend([
            "studio_targets",
            "studio_screenshot",
            "studio_record_start",
            "studio_record_status",
            "studio_record_stop",
        ]);
    }
    if matches!(access, Access::Edit | Access::All) {
        names.extend([
            "studio_projects",
            "studio_inspect",
            "studio_activity",
            "studio_asset",
            "studio_effects",
            "studio_edit",
            "studio_undo",
            "studio_frame",
            "studio_export",
            "studio_export_status",
        ]);
    }
    if access == Access::All {
        names.insert("studio_upload");
    }
    names
}

fn validate_tools(access: Access, result: &Value) -> Result<(), String> {
    let tools = result["tools"]
        .as_array()
        .ok_or("Missing Cap MCP tool list.")?;
    let mut names = BTreeSet::new();
    for tool in tools {
        let name = tool["name"].as_str().ok_or("Invalid Cap MCP tool name.")?;
        if name.is_empty() || !names.insert(name) {
            return Err("Invalid or duplicate Cap MCP tool name.".into());
        }
    }
    if !result["nextCursor"].is_null() || !names.contains("caps_list") {
        return Err("The Cap MCP tool list is incomplete.".into());
    }
    names.retain(|name| name.starts_with("studio_"));
    if names != expected_studio_tools(access) {
        return Err("The Cap MCP tools do not match the selected access level.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replies(access: Access) -> String {
        let init = json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {
                "serverInfo": {"name":"cap"}, "protocolVersion": PROTOCOL,
                "capabilities":{"tools":{}}
            }
        });
        let tools: Vec<_> = std::iter::once("caps_list")
            .chain(expected_studio_tools(access))
            .map(|name| json!({"name":name}))
            .collect();
        let list = json!({"jsonrpc":"2.0","id":2,"result":{"tools":tools}});
        format!("{init}\r\n{list}\r\n")
    }

    #[test]
    fn probe_only_initializes_and_lists_tools_for_the_selected_access() {
        let profiles = [
            (Access::Cloud, 0),
            (Access::Capture, 7),
            (Access::Edit, 12),
            (Access::All, 18),
        ];
        for (access, count) in profiles {
            assert_eq!(expected_studio_tools(access).len(), count);
            let response = replies(access);
            for (selected, _) in profiles {
                let mut sent = Vec::new();
                let result = handshake(selected, response.as_bytes(), &mut sent);
                assert_eq!(
                    result.is_ok(),
                    selected == access,
                    "{selected:?} vs {access:?}"
                );
                let messages: Vec<Value> = serde_json::Deserializer::from_slice(&sent)
                    .into_iter()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(messages.len(), 3);
                assert_eq!(messages[0]["method"], "initialize");
                assert_eq!(messages[0]["params"]["protocolVersion"], PROTOCOL);
                assert_eq!(messages[1]["method"], "notifications/initialized");
                assert!(messages[1].get("id").is_none());
                assert_eq!(messages[2]["method"], "tools/list");
            }
        }
    }

    #[test]
    fn probe_rejects_bad_server_identity_and_incomplete_or_oversized_responses() {
        let valid = replies(Access::Cloud);
        for input in [
            valid.replace("\"name\":\"cap\"", "\"name\":\"other\""),
            valid.replace("\"id\":2", "\"id\":7"),
            valid.replace(PROTOCOL, "unsupported"),
            valid.trim_end().to_owned(),
            format!("{}{valid}", " ".repeat(MAX_BYTES as usize)),
            String::new(),
        ] {
            assert!(handshake(Access::Cloud, input.as_bytes(), std::io::sink()).is_err());
        }
    }

    #[test]
    fn probe_rejects_unexpected_studio_tools_and_incomplete_cloud_lists() {
        for result in [
            json!({"tools":[]}),
            json!({"tools":[{"name":"caps_list"}],"nextCursor":"more"}),
            json!({"tools":[{"name":"caps_list"},{"name":"caps_list"}]}),
            json!({"tools":[{"name":"caps_list"},{"name":"studio_future_tool"}]}),
        ] {
            assert!(validate_tools(Access::Cloud, &result).is_err());
        }
    }
}
