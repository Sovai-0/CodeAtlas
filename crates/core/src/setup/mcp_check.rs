use super::{inspect_client_config, resolve_cli_binary, ConfigState};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const EXPECTED_TOOLS: [&str; 7] = [
    "atlas_context",
    "atlas_inspect",
    "atlas_search",
    "atlas_delta",
    "atlas_memory",
    "atlas_handoff",
    "atlas_refresh",
];

pub fn check(root: &Path, client: &str, revision: &str) -> Result<Value> {
    let start = Instant::now();
    let result = check_server(root, client, revision);
    let code = match &result {
        Ok(reply) if reply["state"] == "responding" => None,
        Ok(_) => Some("timeout"),
        Err(_) => Some("verification_failed"),
    };
    crate::activity::record("diagnostic", Some("CodeAtlas"), Some(root), start, code);
    result
}

fn check_server(root: &Path, client: &str, revision: &str) -> Result<Value> {
    // Never use a command, arguments, cwd or environment from a client file.
    let binary = resolve_cli_binary();
    ensure!(
        binary.is_absolute() && binary.is_file(),
        "Bundled CLI not found"
    );
    let current = || inspect_client_config(client, &binary);
    let config = current()?;
    ensure!(
        config.revision == revision,
        "Settings changed. Reload settings."
    );
    ensure!(
        config.state == ConfigState::Recognized,
        "Unrecognized configuration"
    );
    let resolved = config
        .resolved
        .as_ref()
        .context("CodeAtlas is missing from PATH")?;
    ensure!(
        resolved.canonicalize()? == binary.canonicalize()?,
        "Different CLI installation"
    );
    let mut command = Command::new(&binary);
    command
        .arg("serve")
        .current_dir(root)
        .env("CODEATLAS_DIAGNOSTIC", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let start = Instant::now();
    let codex = client == "codex";
    let allow_empty = codex && !crate::has_index(root);
    let result = probe(command, codex, Duration::from_secs(8))?;
    let elapsed = start.elapsed().as_millis();
    ensure!(current()? == config, "Settings changed. Reload settings.");
    let Some((version, tools)) = result else {
        return Ok(json!({"state":"timeout","binary":binary,"ms":elapsed}));
    };
    validate(&version, &tools, allow_empty)?;
    Ok(json!({"state":"responding","binary":binary,"ms":elapsed,
        "version":version,"count":tools.len()}))
}

fn validate(version: &str, tools: &[String], allow_empty: bool) -> Result<()> {
    ensure!(
        version == SERVER_VERSION,
        "Expected CodeAtlas {SERVER_VERSION}, got {version}. Update Desktop and CLI together."
    );
    ensure!(
        (allow_empty && tools.is_empty())
            || (tools.len() == EXPECTED_TOOLS.len()
                && EXPECTED_TOOLS
                    .iter()
                    .all(|name| tools.iter().any(|tool| tool == name))),
        "Unexpected tools for CodeAtlas {version} ({} returned)",
        tools.len()
    );
    Ok(())
}

type Reply = (String, Vec<String>);

fn probe(mut command: Command, codex: bool, timeout: Duration) -> Result<Option<Reply>> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start bundled CLI")?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (send, recv) = mpsc::channel();
    let worker = std::thread::Builder::new().spawn(move || {
        let _ = send.send(handshake(input, BufReader::new(output), codex));
    });
    let reply = recv.recv_timeout(timeout);
    // Own only this child. Reap it even on an invalid frame or a stalled pipe.
    let _ = child.kill();
    child.wait()?;
    worker?
        .join()
        .map_err(|_| anyhow::anyhow!("MCP reader failed"))?;
    match reply {
        Ok(result) => result.map(Some),
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn response(output: &mut impl BufRead, id: u8) -> Result<Value> {
    let mut line = String::new();
    output.take(1024 * 1024).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "Incomplete or oversized MCP response");
    let frame: Value = serde_json::from_str(&line)?;
    ensure!(
        frame["jsonrpc"] == "2.0"
            && frame["id"] == id
            && frame.get("error").is_none()
            && frame["result"].is_object(),
        "Invalid MCP response to request {id}"
    );
    Ok(frame["result"].clone())
}

fn handshake(mut input: impl Write, mut output: impl BufRead, codex: bool) -> Result<Reply> {
    // Reproduce Codex's no-roots discovery rule, without ever making a tool call.
    let name = if codex {
        "codex-mcp-client"
    } else {
        "codeatlas-desktop-check"
    };
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},
        "clientInfo":{"name":name,"version":env!("CARGO_PKG_VERSION")}
    }});
    writeln!(input, "{init}")?;
    input.flush()?;
    let init = response(&mut output, 1)?;
    ensure!(
        init["serverInfo"]["name"] == "codeatlas"
            && init["capabilities"]["tools"].is_object()
            && init["protocolVersion"] == "2025-11-25",
        "Unexpected MCP server or protocol"
    );
    let version = init["serverInfo"]["version"]
        .as_str()
        .context("Missing version")?;
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )?;
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
    )?;
    input.flush()?;
    let list = response(&mut output, 2)?;
    drop(input);
    ensure!(output.fill_buf()?.is_empty(), "Unexpected extra MCP output");
    let tools = list["tools"]
        .as_array()
        .context("Missing tools")?
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .map(str::to_owned)
                .context("Missing tool name")
        })
        .collect::<Result<_>>()?;
    Ok((version.into(), tools))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_contract() {
        let mut tools = EXPECTED_TOOLS.map(String::from);
        assert!(validate(SERVER_VERSION, &tools, false).is_ok());
        assert!(validate("0.5.0", &tools, false).is_err());
        tools[0] = tools[1].clone();
        assert!(validate(SERVER_VERSION, &tools, true).is_err());
        assert!(validate(SERVER_VERSION, &[], true).is_ok());
        assert!(validate(SERVER_VERSION, &[], false).is_err());
        assert!(validate("unknown", &[], true).is_err());
        assert!(response(&mut &b"log\n"[..], 1).is_err());
    }

    #[test]
    fn stalled_process() {
        #[cfg(windows)]
        let mut command = Command::new("powershell.exe");
        #[cfg(windows)]
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep 30",
        ]);
        #[cfg(not(windows))]
        let mut command = Command::new("sleep");
        #[cfg(not(windows))]
        command.arg("30");
        let start = Instant::now();
        assert!(probe(command, false, Duration::from_millis(150))
            .unwrap()
            .is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
