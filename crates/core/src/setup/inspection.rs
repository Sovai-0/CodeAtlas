use super::{desired_json_entry, read_for_inspection, AgentClient};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigState {
    #[default]
    Missing,
    Recognized,
    Disabled,
    Conflict,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ClientConfig {
    pub state: ConfigState,
    pub via_path: bool,
    pub resolved: Option<PathBuf>,
    pub revision: String,
}

fn path_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "codeatlas.exe"
    } else {
        "codeatlas"
    };
    env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                path.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            path.is_file()
        })
}

impl ClientConfig {
    pub(super) fn read(client: AgentClient, file: &Path, binary: &Path) -> Self {
        match read_for_inspection(file) {
            Ok(text) => Self::parse(client, &text, binary),
            Err(_) => Self {
                state: ConfigState::Error,
                ..Self::default()
            },
        }
    }

    pub(super) fn parse(client: AgentClient, text: &str, binary: &Path) -> Self {
        let mut config = Self {
            revision: blake3::hash(text.as_bytes()).to_hex().to_string(),
            ..Self::default()
        };
        if !text.trim().is_empty() {
            config.state = config.classify(client, text, binary);
        }
        config
    }

    fn classify(&mut self, client: AgentClient, text: &str, binary: &Path) -> ConfigState {
        use ConfigState::*;
        let (key, parsed) = if client == AgentClient::Codex {
            ("mcp_servers", toml::from_str::<Value>(text).ok())
        } else {
            (
                desired_json_entry(client, "").0,
                serde_json::from_str(text).ok(),
            )
        };
        let Some(Value::Object(root)) = parsed else {
            return Error;
        };
        let Some(section) = root.get(key) else {
            return Missing;
        };
        if !section.is_object() {
            return Error;
        }
        let Some(entry) = section.get("codeatlas") else {
            return Missing;
        };
        if entry.get("enabled").is_some_and(|v| !v.is_boolean())
            || entry.get("disabled").is_some_and(|v| !v.is_boolean())
            || entry.get("url").is_some()
            || entry.get("serverUrl").is_some()
        {
            return Conflict;
        }
        let command = if client == AgentClient::OpenCode {
            let Some(parts) = entry["command"].as_array() else {
                return Conflict;
            };
            if entry["type"] != "local"
                || parts.len() != 2
                || parts[1] != "serve"
                || entry.get("args").is_some()
            {
                return Conflict;
            }
            parts[0].as_str()
        } else {
            if entry.get("type").is_some_and(|v| v != "stdio") || entry["args"] != json!(["serve"])
            {
                return Conflict;
            }
            entry["command"].as_str()
        };
        let Some(command) = command else {
            return Conflict;
        };
        self.via_path = command == "codeatlas"
            || (cfg!(windows)
                && (command.eq_ignore_ascii_case("codeatlas.exe")
                    || command.eq_ignore_ascii_case("codeatlas")));
        self.resolved = if self.via_path {
            path_binary()
        } else if Path::new(command).is_absolute() {
            Some(PathBuf::from(command))
        } else {
            return Conflict;
        };
        if let Some(path) = &self.resolved {
            if path != binary
                && !matches!((path.canonicalize(), binary.canonicalize()),
                (Ok(actual), Ok(expected)) if binary.is_absolute() && actual == expected)
            {
                return Conflict;
            }
        }
        if entry["enabled"] == false || entry["disabled"] == true {
            return Disabled;
        }
        Recognized
    }
}

#[cfg(test)]
mod tests {
    use super::ConfigState::*;
    use super::*;

    #[test]
    fn inspect_client_formats() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("Мой CLI's").join("codeatlas");
        let file = dir.path().join("config.toml");
        let original = "note = '''\n[mcp_servers.codeatlas]\n'''";
        std::fs::write(&file, original).unwrap();
        super::super::append_codex_toml(&file, &binary).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.starts_with(original));
        assert!(super::super::append_codex_toml(&file, &binary).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
        for client in AgentClient::ALL {
            let snippet = super::super::render_client_snippet(client, &binary);
            assert_eq!(
                ClientConfig::parse(client, &snippet, &binary).state,
                Recognized,
                "{client:?}"
            );
        }
        let codex = |text: &str| ClientConfig::parse(AgentClient::Codex, text, &binary).state;
        assert_eq!(codex(""), Missing);
        assert_eq!(codex("[mcp_servers.codeatlas"), Error);
        assert_eq!(
            codex("# [mcp_servers.codeatlas]\n# command='codeatlas'"),
            Missing
        );
        let header = "[mcp_servers.codeatlas]\n";
        for fields in [
            "# command='codeatlas'\nargs=['serve']",
            "command='other'\nargs=['serve']",
            "command='codeatlas'\nargs=['server']",
            "command='codeatlas'\nargs=['serve','extra']",
        ] {
            assert_eq!(codex(&format!("{header}{fields}")), Conflict);
        }
        let text = |path: &Path| {
            json!({"mcpServers":{"codeatlas":{
                "command":path,"args":["serve"],"env":{"X":"1"},"timeout":15
            }}})
            .to_string()
        };
        let parse = |s: &str| ClientConfig::parse(AgentClient::Cursor, s, &binary).state;
        assert_eq!(parse(&text(&binary)), Recognized);
        assert_eq!(parse(&text(&dir.path().join("codeatlas"))), Conflict);
        assert_eq!(parse("{"), Error);
        let snippet = super::super::render_client_snippet(AgentClient::Codex, &binary);
        assert_eq!(codex(&format!("{snippet}\nenabled=false")), Disabled);
    }
}
