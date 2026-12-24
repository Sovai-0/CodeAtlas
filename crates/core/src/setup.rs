use crate::{
    exports::{upsert_marked_guide, GuideInstall, GLOBAL_GUIDE},
    has_index, project_name, project_root,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const APP_IDENTIFIER: &str = "local.codeatlas.desktop";
const MAX_REGISTERED_PROJECTS: usize = 50;

fn default_auto_update() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisteredProject {
    pub root: String,
    pub name: String,
    #[serde(default = "default_auto_update")]
    pub auto_update: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentClient {
    OpenCode,
    Codex,
    ClaudeCode,
    Antigravity,
    Cursor,
    Windsurf,
    VsCode,
    ClaudeDesktop,
}

impl AgentClient {
    pub const ALL: [Self; 8] = [
        Self::OpenCode,
        Self::Codex,
        Self::ClaudeCode,
        Self::Antigravity,
        Self::Cursor,
        Self::Windsurf,
        Self::VsCode,
        Self::ClaudeDesktop,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::OpenCode => "opencode",
            Self::Codex => "codex",
            Self::ClaudeCode => "claude",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::VsCode => "vscode",
            Self::ClaudeDesktop => "claude-desktop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenCode => "OpenCode",
            Self::Codex => "OpenAI Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Google Antigravity",
            Self::Cursor => "Cursor",
            Self::Windsurf => "Windsurf",
            Self::VsCode => "VS Code (Copilot MCP)",
            Self::ClaudeDesktop => "Claude Desktop",
        }
    }

    pub fn parse_selection(raw: &str) -> Result<Vec<Self>> {
        let key = raw.trim().to_ascii_lowercase();
        match key.as_str() {
            "" | "detected" | "auto" => Ok(Vec::new()),
            "all" => Ok(Self::ALL.to_vec()),
            "opencode" => Ok(vec![Self::OpenCode]),
            "codex" => Ok(vec![Self::Codex]),
            "claude" | "claude-code" | "claudecode" => Ok(vec![Self::ClaudeCode]),
            "antigravity" | "agy" | "gemini" => Ok(vec![Self::Antigravity]),
            "cursor" => Ok(vec![Self::Cursor]),
            "windsurf" | "codeium" => Ok(vec![Self::Windsurf]),
            "vscode" | "code" | "copilot" => Ok(vec![Self::VsCode]),
            "claude-desktop" | "claudedesktop" => Ok(vec![Self::ClaudeDesktop]),
            other => bail!(
                "Unknown MCP client '{other}'. Expected one of: detected, all, opencode, codex, claude, antigravity, cursor, windsurf, vscode, claude-desktop"
            ),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentClientStatus {
    pub id: String,
    pub label: String,
    pub config_path: String,
    pub detected: bool,
    pub configured: bool,
    pub updated: bool,
    pub format: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CliPathStatus {
    pub binary: String,
    pub install_entry: String,
    pub in_path: bool,
    pub updated: bool,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SetupOverview {
    pub binary: String,
    pub path: CliPathStatus,
    pub clients: Vec<AgentClientStatus>,
    pub global_guides: Vec<GlobalGuideStatus>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GlobalGuideStatus {
    pub id: String,
    pub label: String,
    pub path: String,
    pub detected: bool,
    pub installed: bool,
}

pub fn user_home_dir() -> Option<PathBuf> {
    if let Some(custom) = env::var_os("CODEATLAS_HOME_DIR") {
        if !custom.is_empty() {
            return Some(PathBuf::from(custom));
        }
    }
    if cfg!(windows) {
        env::var_os("USERPROFILE")
            .or_else(|| env::var_os("HOME"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn roaming_config_base(home: &Path) -> PathBuf {
    let isolated_home = env::var_os("CODEATLAS_HOME_DIR").is_some_and(|v| !v.is_empty());
    if cfg!(windows) {
        if !isolated_home {
            if let Some(appdata) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
                return PathBuf::from(appdata);
            }
        }
        home.join("AppData").join("Roaming")
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        if !isolated_home {
            if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
                return PathBuf::from(xdg);
            }
        }
        home.join(".config")
    }
}

/// Cross-platform path to `projects.json` matching Tauri's `app.path().app_config_dir()`.
pub fn shared_projects_registry_path() -> Option<PathBuf> {
    if let Some(custom) = env::var_os("CODEATLAS_CONFIG_DIR") {
        if !custom.is_empty() {
            return Some(PathBuf::from(custom).join("projects.json"));
        }
    }
    let home = user_home_dir()?;
    Some(
        roaming_config_base(&home)
            .join(APP_IDENTIFIER)
            .join("projects.json"),
    )
}

fn norm_path_key(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    let stripped = trimmed.trim_end_matches('/');
    if cfg!(windows) {
        stripped.to_ascii_lowercase()
    } else {
        stripped.to_string()
    }
}

pub fn read_registered_projects() -> Vec<RegisteredProject> {
    let Some(path) = shared_projects_registry_path() else {
        return Vec::new();
    };
    fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<RegisteredProject>>(&bytes).ok())
        .unwrap_or_default()
}

/// Serialize CLI and Desktop edits across atomic replacements of projects.json.
pub fn update_registered_projects(
    path: &Path,
    edit: impl FnOnce(&mut Vec<RegisteredProject>) -> Result<()>,
) -> Result<Vec<RegisteredProject>> {
    let parent = path.parent().context("Missing project list directory")?;
    fs::create_dir_all(parent)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("json.lock"))?;
    if !fs4::fs_std::FileExt::try_lock_exclusive(&lock)? {
        bail!("Another process is updating the project list. Try again.");
    }
    let mut entries = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    edit(&mut entries)?;
    write_regular_file(path, &serde_json::to_vec_pretty(&entries)?)?;
    Ok(entries)
}

pub fn registered_indexed_projects() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for entry in read_registered_projects() {
        let candidate = Path::new(&entry.root);
        if !candidate.is_dir() {
            continue;
        }
        let Ok(clean) = project_root(candidate) else {
            continue;
        };
        if !has_index(&clean) {
            continue;
        }
        let key = norm_path_key(&clean.display().to_string());
        if !seen.contains(&key) {
            seen.push(key);
            out.push(clean);
        }
    }
    out
}

/// Adds or refreshes `root` in the shared `projects.json` registry when indexed via CLI,
/// skipping ephemeral OS temp directories unless `CODEATLAS_CONFIG_DIR` is explicitly set.
pub fn register_cli_indexed_project(root: &Path) {
    if env::var_os("CODEATLAS_SKIP_REGISTRY").is_some() {
        return;
    }
    let Ok(clean) = project_root(root) else {
        return;
    };
    if env::var_os("CODEATLAS_CONFIG_DIR").is_none() {
        if let Ok(tmp) = env::temp_dir().canonicalize() {
            let tmp_clean = project_root(&tmp).unwrap_or(tmp);
            if clean.starts_with(&tmp_clean) {
                return;
            }
        }
        if clean.starts_with(env::temp_dir()) {
            return;
        }
    }
    let Some(reg_path) = shared_projects_registry_path() else {
        return;
    };
    let root_str = clean.display().to_string();
    let key = norm_path_key(&root_str);
    // Registration remains best-effort after a successful CLI index.
    let _ = update_registered_projects(&reg_path, |entries| {
        let prev_auto = entries
            .iter()
            .find(|e| norm_path_key(&e.root) == key)
            .map(|e| e.auto_update)
            .unwrap_or(true);
        entries.retain(|e| norm_path_key(&e.root) != key);
        entries.insert(
            0,
            RegisteredProject {
                root: root_str,
                name: project_name(&clean),
                auto_update: prev_auto,
            },
        );
        entries.truncate(MAX_REGISTERED_PROJECTS);
        Ok(())
    });
}

/// Resolves the `codeatlas` CLI executable from either `codeatlas` itself or `codeatlas-desktop`
/// across Windows NSIS, macOS `.app`, Linux `.deb`, and portable builds.
pub fn resolve_cli_binary() -> PathBuf {
    let exe_name = if cfg!(windows) {
        "codeatlas.exe"
    } else {
        "codeatlas"
    };
    if let Ok(raw_exe) = env::current_exe() {
        let exe = crate::strip_windows_verbatim(raw_exe.canonicalize().unwrap_or(raw_exe));
        if exe
            .file_stem()
            .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case("codeatlas"))
            && exe.is_file()
        {
            return exe;
        }
        if let Some(dir) = exe.parent() {
            for candidate in [
                dir.join(exe_name),
                dir.join("resources").join(exe_name),
                dir.join("..").join("Resources").join(exe_name),
                dir.join("../lib/CodeAtlas").join(exe_name),
                dir.join("../lib/codeatlas-desktop").join(exe_name),
                PathBuf::from("/usr/lib/CodeAtlas").join(exe_name),
                PathBuf::from("/usr/lib/codeatlas-desktop").join(exe_name),
            ] {
                if candidate.is_file() {
                    let resolved = crate::strip_windows_verbatim(
                        candidate.canonicalize().unwrap_or(candidate),
                    );
                    ensure_unix_executable(&resolved);
                    return resolved;
                }
            }
        }
    }
    PathBuf::from(exe_name)
}

fn ensure_unix_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mode = meta.permissions().mode();
            if mode & 0o111 == 0 {
                let mut perms = meta.permissions();
                perms.set_mode(mode | 0o755);
                let _ = fs::set_permissions(path, perms);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn client_paths(home: &Path, client: AgentClient) -> (PathBuf, PathBuf) {
    let roaming = roaming_config_base(home);
    match client {
        AgentClient::OpenCode => {
            let dir = home.join(".config").join("opencode");
            (dir.join("opencode.json"), dir)
        }
        AgentClient::Codex => {
            let dir = home.join(".codex");
            (dir.join("config.toml"), dir)
        }
        AgentClient::ClaudeCode => (home.join(".claude.json"), home.join(".claude")),
        AgentClient::Antigravity => {
            let dir = home.join(".gemini").join("antigravity");
            (dir.join("mcp_config.json"), dir)
        }
        AgentClient::Cursor => {
            let dir = home.join(".cursor");
            (dir.join("mcp.json"), dir)
        }
        AgentClient::Windsurf => {
            let dir = home.join(".codeium").join("windsurf");
            (dir.join("mcp_config.json"), dir)
        }
        AgentClient::VsCode => {
            let dir = roaming.join("Code").join("User");
            (dir.join("mcp.json"), dir)
        }
        AgentClient::ClaudeDesktop => {
            let dir = roaming.join("Claude");
            (dir.join("claude_desktop_config.json"), dir)
        }
    }
}

pub fn render_client_snippet(client: AgentClient, cli_binary: &Path) -> String {
    let raw = cli_binary.display().to_string();
    let slash = raw.replace('\\', "/");
    match client {
        AgentClient::Codex => format!(
            "[mcp_servers.codeatlas]\ncommand = '{}'\nargs = ['serve']\n",
            raw.replace('\'', "''"),
        ),
        AgentClient::OpenCode => serde_json::to_string_pretty(&json!({
            "$schema": "https://opencode.ai/config.json",
            "mcp": {
                "codeatlas": {
                    "type": "local",
                    "command": [slash, "serve"],
                    "enabled": true
                }
            }
        }))
        .unwrap_or_default(),
        AgentClient::ClaudeCode => serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "codeatlas": {
                    "type": "stdio",
                    "command": slash,
                    "args": ["serve"]
                }
            }
        }))
        .unwrap_or_default(),
        AgentClient::VsCode => serde_json::to_string_pretty(&json!({
            "servers": {
                "codeatlas": {
                    "type": "stdio",
                    "command": slash,
                    "args": ["serve"]
                }
            }
        }))
        .unwrap_or_default(),
        AgentClient::Antigravity
        | AgentClient::Cursor
        | AgentClient::Windsurf
        | AgentClient::ClaudeDesktop => serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "codeatlas": {
                    "command": slash,
                    "args": ["serve"]
                }
            }
        }))
        .unwrap_or_default(),
    }
}

fn desired_json_entry(client: AgentClient, cli_slash: &str) -> (&'static str, Value) {
    match client {
        AgentClient::OpenCode => (
            "mcp",
            json!({
                "type": "local",
                "command": [cli_slash, "serve"],
                "enabled": true
            }),
        ),
        AgentClient::ClaudeCode => (
            "mcpServers",
            json!({
                "type": "stdio",
                "command": cli_slash,
                "args": ["serve"]
            }),
        ),
        AgentClient::VsCode => (
            "servers",
            json!({
                "type": "stdio",
                "command": cli_slash,
                "args": ["serve"]
            }),
        ),
        AgentClient::Antigravity
        | AgentClient::Cursor
        | AgentClient::Windsurf
        | AgentClient::ClaudeDesktop => (
            "mcpServers",
            json!({
                "command": cli_slash,
                "args": ["serve"]
            }),
        ),
        AgentClient::Codex => unreachable!("Codex uses TOML"),
    }
}

fn read_for_inspection(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => bail!("Cannot read {}: {err}", path.display()),
    }
}

fn is_client_configured(client: AgentClient, config_path: &Path, cli_binary: &Path) -> bool {
    fs::read_to_string(config_path)
        .is_ok_and(|content| matches_client_config(client, &content, cli_binary))
}

fn matches_client_config(client: AgentClient, content: &str, cli_binary: &Path) -> bool {
    let raw = cli_binary.display().to_string();
    let slash = raw.replace('\\', "/");
    if client == AgentClient::Codex {
        let Some((start, end)) = find_toml_section(content, "mcp_servers.codeatlas") else {
            return false;
        };
        let block = &content[start..end];
        return block.contains("serve") && (block.contains(&raw) || block.contains(&slash));
    }
    let Ok(parsed) = serde_json::from_str::<Value>(content) else {
        return false;
    };
    let (container_key, expected) = desired_json_entry(client, &slash);
    parsed
        .get(container_key)
        .and_then(|c| c.get("codeatlas"))
        .is_some_and(|actual| actual == &expected)
}

fn find_toml_section(content: &str, section: &str) -> Option<(usize, usize)> {
    let target_header = format!("[{section}]");
    let mut offset = 0usize;
    let mut section_start = None;
    for line in content.split_inclusive('\n') {
        let trimmed = line.trim();
        let code_part = trimmed.split('#').next().unwrap_or("").trim();
        if section_start.is_none() {
            if code_part == target_header {
                section_start = Some(offset);
            }
        } else if code_part.starts_with('[') && code_part.ends_with(']') {
            return section_start.map(|s| (s, offset));
        }
        offset += line.len();
    }
    section_start.map(|s| (s, content.len()))
}

fn upsert_codex_toml(config_path: &Path, cli_binary: &Path) -> Result<bool> {
    let existing = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    let eol = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let raw = cli_binary.display().to_string().replace('\'', "''");
    let desired_section =
        format!("[mcp_servers.codeatlas]{eol}command = '{raw}'{eol}args = ['serve']{eol}");

    let updated_text =
        if let Some((start, end)) = find_toml_section(&existing, "mcp_servers.codeatlas") {
            let current = &existing[start..end];
            if current.trim() == desired_section.trim() {
                return Ok(false);
            }
            let mut out = String::with_capacity(existing.len() + desired_section.len());
            out.push_str(&existing[..start]);
            out.push_str(&desired_section);
            if end < existing.len() && !existing[end..].starts_with(['\r', '\n']) {
                out.push_str(eol);
            }
            out.push_str(&existing[end..]);
            out
        } else if existing.trim().is_empty() {
            desired_section
        } else {
            let mut out = existing;
            if !out.ends_with('\n') {
                out.push_str(eol);
            }
            if !out.ends_with(&format!("{eol}{eol}")) {
                out.push_str(eol);
            }
            out.push_str(&desired_section);
            out
        };

    write_regular_file(config_path, updated_text.as_bytes())?;
    Ok(true)
}

fn upsert_json_client(client: AgentClient, config_path: &Path, cli_binary: &Path) -> Result<bool> {
    let existing = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    let mut root_obj: Map<String, Value> = if existing.trim().is_empty() {
        let mut fresh = Map::new();
        if client == AgentClient::OpenCode {
            fresh.insert(
                "$schema".into(),
                Value::String("https://opencode.ai/config.json".into()),
            );
        }
        fresh
    } else {
        match serde_json::from_str::<Value>(&existing).with_context(|| {
            format!(
                "Existing {} is not valid JSON; refusing to overwrite",
                config_path.display()
            )
        })? {
            Value::Object(map) => map,
            _ => bail!(
                "Expected top-level JSON object in {}",
                config_path.display()
            ),
        }
    };

    let slash = cli_binary.display().to_string().replace('\\', "/");
    let (container_key, entry_val) = desired_json_entry(client, &slash);
    let container_val = root_obj
        .entry(container_key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(container_map) = container_val.as_object_mut() else {
        bail!(
            "`{container_key}` in {} is not a JSON object",
            config_path.display()
        );
    };
    if container_map.get("codeatlas") == Some(&entry_val) {
        return Ok(false);
    }
    container_map.insert("codeatlas".into(), entry_val);

    let mut serialized = serde_json::to_string_pretty(&Value::Object(root_obj))?;
    serialized.push('\n');
    write_regular_file(config_path, serialized.as_bytes())?;
    Ok(true)
}

fn write_regular_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Ok(meta) = path.symlink_metadata() {
        if meta.is_symlink() || crate::is_reparse_point(&meta) || !meta.is_file() {
            bail!("Refusing to write non-regular file {}", path.display());
        }
    }
    let parent = path.parent().context("Missing config parent directory")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    use std::io::Write;
    temp.write_all(bytes)?;
    temp.flush()?;
    temp.persist(path)
        .with_context(|| format!("Failed to save {}", path.display()))?;
    Ok(())
}

pub fn inspect_agent_clients(cli_binary: &Path) -> Result<Vec<AgentClientStatus>> {
    let home = user_home_dir().context("Could not determine user home directory")?;
    let mut list = Vec::with_capacity(AgentClient::ALL.len());
    for client in AgentClient::ALL {
        let (cfg_path, detect_dir) = client_paths(&home, client);
        let detected = cfg_path.is_file() || detect_dir.is_dir();
        let content = read_for_inspection(&cfg_path)?;
        let configured = matches_client_config(client, &content, cli_binary);
        list.push(AgentClientStatus {
            id: client.id().into(),
            label: client.label().into(),
            config_path: cfg_path.display().to_string(),
            detected,
            configured,
            updated: false,
            format: if client == AgentClient::Codex {
                "toml".into()
            } else {
                "json".into()
            },
            snippet: render_client_snippet(client, cli_binary),
        });
    }
    Ok(list)
}

pub fn configure_agent_clients(
    selection: &str,
    cli_binary: &Path,
    dry_run: bool,
) -> Result<Vec<AgentClientStatus>> {
    let home = user_home_dir().context("Could not determine user home directory")?;
    let explicit = AgentClient::parse_selection(selection)?;
    let target_clients: Vec<AgentClient> = if explicit.is_empty() {
        let detected: Vec<AgentClient> = AgentClient::ALL
            .into_iter()
            .filter(|c| {
                let (cfg, dir) = client_paths(&home, *c);
                cfg.is_file() || dir.is_dir()
            })
            .collect();
        detected
    } else {
        explicit
    };

    let mut results = Vec::with_capacity(target_clients.len());
    for client in target_clients {
        let (cfg_path, detect_dir) = client_paths(&home, client);
        let detected = cfg_path.is_file() || detect_dir.is_dir();
        let already = is_client_configured(client, &cfg_path, cli_binary);
        let updated = if dry_run {
            !already
        } else if client == AgentClient::Codex {
            upsert_codex_toml(&cfg_path, cli_binary)?
        } else {
            upsert_json_client(client, &cfg_path, cli_binary)?
        };
        let configured = if dry_run {
            already
        } else {
            is_client_configured(client, &cfg_path, cli_binary)
        };
        results.push(AgentClientStatus {
            id: client.id().into(),
            label: client.label().into(),
            config_path: cfg_path.display().to_string(),
            detected,
            configured,
            updated,
            format: if client == AgentClient::Codex {
                "toml".into()
            } else {
                "json".into()
            },
            snippet: render_client_snippet(client, cli_binary),
        });
    }
    Ok(results)
}

fn global_guide_targets(home: &Path) -> Vec<(&'static str, &'static str, PathBuf, PathBuf)> {
    vec![
        (
            "codex",
            "Codex (~/.codex/AGENTS.md)",
            home.join(".codex").join("AGENTS.md"),
            home.join(".codex"),
        ),
        (
            "claude",
            "Claude Code (~/.claude/CLAUDE.md)",
            home.join(".claude").join("CLAUDE.md"),
            home.join(".claude"),
        ),
        (
            "opencode",
            "OpenCode (~/.config/opencode/AGENTS.md)",
            home.join(".config").join("opencode").join("AGENTS.md"),
            home.join(".config").join("opencode"),
        ),
        (
            "gemini",
            "Antigravity / Gemini (~/.gemini/GEMINI.md)",
            home.join(".gemini").join("GEMINI.md"),
            home.join(".gemini"),
        ),
    ]
}

pub fn inspect_global_guides() -> Result<Vec<GlobalGuideStatus>> {
    let home = user_home_dir().context("Could not determine user home directory")?;
    let mut out = Vec::new();
    for (id, label, path, dir) in global_guide_targets(&home) {
        let detected = path.is_file() || dir.is_dir();
        let installed = read_for_inspection(&path)?.contains("<!-- codeatlas:begin -->");
        out.push(GlobalGuideStatus {
            id: id.into(),
            label: label.into(),
            path: path.display().to_string(),
            detected,
            installed,
        });
    }
    Ok(out)
}

pub fn install_global_agent_guide(target: &str) -> Result<Vec<GuideInstall>> {
    let home = user_home_dir().context("Could not determine user home directory")?;
    let key = target.trim().to_ascii_lowercase();
    let all = global_guide_targets(&home);
    let chosen: Vec<_> = match key.as_str() {
        "detected" | "auto" => all
            .into_iter()
            .filter(|(_, _, path, dir)| path.is_file() || dir.is_dir())
            .collect(),
        "all" => all,
        "codex" | "agents" | "agents.md" => {
            all.into_iter().filter(|(id, ..)| *id == "codex").collect()
        }
        "claude" | "claude.md" => all.into_iter().filter(|(id, ..)| *id == "claude").collect(),
        "opencode" => all
            .into_iter()
            .filter(|(id, ..)| *id == "opencode")
            .collect(),
        "gemini" | "gemini.md" | "antigravity" | "agy" => {
            all.into_iter().filter(|(id, ..)| *id == "gemini").collect()
        }
        other => bail!(
            "Unknown global guide target '{other}'. Expected one of: codex, claude, opencode, gemini, detected, all"
        ),
    };

    let mut installed = Vec::with_capacity(chosen.len());
    for (id, _, path, dir) in chosen {
        fs::create_dir_all(&dir)?;
        let clean_dir = crate::strip_windows_verbatim(dir.canonicalize().unwrap_or(dir));
        let file_name = path.file_name().context("Missing global guide file name")?;
        let clean_path = clean_dir.join(file_name);
        let updated = upsert_marked_guide(
            &clean_path,
            "## CodeAtlas (when active in workspace)",
            GLOBAL_GUIDE,
        )?;
        installed.push(GuideInstall {
            target: id.into(),
            path: clean_path.display().to_string(),
            updated,
        });
    }
    Ok(installed)
}

fn dir_in_env_path(target_dir: &Path) -> bool {
    let target_key = norm_path_key(&target_dir.display().to_string());
    env::var_os("PATH").is_some_and(|raw| {
        env::split_paths(&raw)
            .any(|entry| norm_path_key(&entry.display().to_string()) == target_key)
    })
}

pub fn cli_path_status(cli_binary: &Path) -> Result<CliPathStatus> {
    if cfg!(windows) {
        let dir = cli_binary
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let in_env = dir_in_env_path(&dir);
        let in_user_reg = windows_user_path_contains(&dir).unwrap_or(false);
        let in_path = in_env || in_user_reg;
        Ok(CliPathStatus {
            binary: cli_binary.display().to_string(),
            install_entry: dir.display().to_string(),
            in_path,
            updated: false,
            hint: (!in_path)
                .then(|| "Run `codeatlas path --install` or click Add CLI to PATH.".into()),
        })
    } else {
        let home = user_home_dir().context("Could not determine user home directory")?;
        let bin_dir = home.join(".local").join("bin");
        let link = bin_dir.join("codeatlas");
        let link_matches = link
            .canonicalize()
            .ok()
            .zip(cli_binary.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);
        let dir_in_path =
            dir_in_env_path(&bin_dir) || cli_binary.parent().is_some_and(dir_in_env_path);
        let in_path =
            dir_in_path && (link_matches || cli_binary.parent().is_some_and(dir_in_env_path));
        let hint = if !dir_in_env_path(&bin_dir) {
            Some(
                "Ensure ~/.local/bin is in your shell PATH: export PATH=\"$HOME/.local/bin:$PATH\""
                    .into(),
            )
        } else {
            None
        };
        Ok(CliPathStatus {
            binary: cli_binary.display().to_string(),
            install_entry: link.display().to_string(),
            in_path,
            updated: false,
            hint,
        })
    }
}

pub fn install_cli_to_path(cli_binary: &Path) -> Result<CliPathStatus> {
    if !cli_binary.is_file() {
        bail!("CLI binary not found at {}", cli_binary.display());
    }
    if cfg!(windows) {
        let dir = cli_binary
            .parent()
            .context("CLI binary has no parent directory")?;
        let updated = windows_add_to_user_path(dir)?;
        Ok(CliPathStatus {
            binary: cli_binary.display().to_string(),
            install_entry: dir.display().to_string(),
            in_path: true,
            updated,
            hint: updated
                .then(|| "Open a new terminal window for the updated PATH to take effect.".into()),
        })
    } else {
        let home = user_home_dir().context("Could not determine user home directory")?;
        let bin_dir = home.join(".local").join("bin");
        fs::create_dir_all(&bin_dir)?;
        ensure_unix_executable(cli_binary);
        let link = bin_dir.join("codeatlas");
        let real_target = cli_binary
            .canonicalize()
            .unwrap_or_else(|_| cli_binary.to_path_buf());
        if real_target == link {
            return cli_path_status(cli_binary);
        }
        let already = link
            .canonicalize()
            .ok()
            .is_some_and(|existing| existing == real_target);
        if !already {
            if link.symlink_metadata().is_ok() {
                fs::remove_file(&link)?;
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&real_target, &link)
                .with_context(|| format!("Failed to symlink {}", link.display()))?;
        }
        let dir_in_path = dir_in_env_path(&bin_dir);
        Ok(CliPathStatus {
            binary: real_target.display().to_string(),
            install_entry: link.display().to_string(),
            in_path: dir_in_path,
            updated: !already,
            hint: (!dir_in_path).then(|| {
                "Add ~/.local/bin to your shell profile: export PATH=\"$HOME/.local/bin:$PATH\""
                    .into()
            }),
        })
    }
}

#[cfg(windows)]
fn windows_user_path_contains(dir: &Path) -> Result<bool> {
    let target = norm_path_key(&dir.display().to_string());
    let out = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Environment]::GetEnvironmentVariable('Path', 'User')",
        ])
        .output()
        .context("Failed to query HKCU Environment Path")?;
    let current = String::from_utf8_lossy(&out.stdout);
    Ok(current
        .trim()
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .any(|entry| norm_path_key(entry) == target))
}

#[cfg(not(windows))]
fn windows_user_path_contains(_dir: &Path) -> Result<bool> {
    Ok(false)
}

#[cfg(windows)]
fn windows_add_to_user_path(dir: &Path) -> Result<bool> {
    if env::var_os("CODEATLAS_HOME_DIR").is_some() {
        // Isolated unit-test mode: never mutate the host user's real HKCU\Environment\Path.
        return Ok(true);
    }
    if windows_user_path_contains(dir)? {
        return Ok(false);
    }
    let dir_str = dir.display().to_string();
    let status = std::process::Command::new("powershell.exe")
        .env("CODEATLAS_ADD_DIR", &dir_str)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$add = $env:CODEATLAS_ADD_DIR; \
             $cur = [Environment]::GetEnvironmentVariable('Path', 'User'); \
             $parts = @(); if ($cur) { $parts = $cur -split ';' | Where-Object { $_.Trim() -ne '' } }; \
             if (-not ($parts | Where-Object { $_.TrimEnd('\\','/').ToLowerInvariant() -eq $add.TrimEnd('\\','/').ToLowerInvariant() })) { \
               $next = (($parts + $add) -join ';'); \
               [Environment]::SetEnvironmentVariable('Path', $next, 'User'); \
             }",
        ])
        .status()
        .context("Failed to update HKCU Environment Path")?;
    if !status.success() {
        bail!("PowerShell exited with status {status} while updating user PATH");
    }
    Ok(true)
}

#[cfg(not(windows))]
fn windows_add_to_user_path(_dir: &Path) -> Result<bool> {
    Ok(false)
}

pub fn setup_overview() -> Result<SetupOverview> {
    let binary = resolve_cli_binary();
    Ok(SetupOverview {
        path: cli_path_status(&binary)?,
        clients: inspect_agent_clients(&binary)?,
        global_guides: inspect_global_guides()?,
        binary: binary.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Serialize env-overriding setup tests inside this module.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn inspection_distinguishes_missing_and_unreadable_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        assert_eq!(read_for_inspection(&path).unwrap(), "");
        fs::create_dir(&path).unwrap();
        let message = read_for_inspection(&path).unwrap_err().to_string();
        assert!(message.contains("Cannot read"));
        assert!(message.contains("settings.json"));
    }

    #[test]
    fn setup_writes_non_destructive_opencode_codex_claude_vscode_and_global_guides() {
        let _guard = ENV_LOCK.lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let cfg_dir = temp.path().join("appcfg");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();

        let fake_cli = temp.path().join(if cfg!(windows) {
            "codeatlas.exe"
        } else {
            "codeatlas"
        });
        fs::write(&fake_cli, b"binary").unwrap();

        // Seed existing user configs with unrelated keys to verify non-destructive merging.
        let opencode_dir = home.join(".config").join("opencode");
        fs::create_dir_all(&opencode_dir).unwrap();
        fs::write(
            opencode_dir.join("opencode.json"),
            r#"{"$schema":"https://opencode.ai/config.json","model":"anthropic/claude-sonnet-4-5","mcp":{"other":{"type":"local","command":["other-mcp"]}}}"#,
        )
        .unwrap();

        let codex_dir = home.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("config.toml"),
            "model = \"gpt-5.3-codex\"\n\n[mcp_servers.other]\ncommand = 'other'\n",
        )
        .unwrap();

        fs::write(
            home.join(".claude.json"),
            r#"{"numStartups":42,"mcpServers":{"existing":{"command":"foo","args":[]}}}"#,
        )
        .unwrap();

        let prev_home = env::var_os("CODEATLAS_HOME_DIR");
        let prev_cfg = env::var_os("CODEATLAS_CONFIG_DIR");
        env::set_var("CODEATLAS_HOME_DIR", &home);
        env::set_var("CODEATLAS_CONFIG_DIR", &cfg_dir);

        let result = (|| -> Result<()> {
            // 1. Auto-detected setup configures OpenCode, Codex, and Claude Code without touching Cursor/Windsurf
            let configured = configure_agent_clients("detected", &fake_cli, false)?;
            let ids: Vec<&str> = configured.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(ids, vec!["opencode", "codex", "claude"]);
            assert!(configured.iter().all(|c| c.configured && c.updated));

            // Idempotent second run reports updated=false
            let second = configure_agent_clients("detected", &fake_cli, false)?;
            assert!(second.iter().all(|c| c.configured && !c.updated));

            // Verify OpenCode preserved `model` and `mcp.other`
            let oc: Value =
                serde_json::from_str(&fs::read_to_string(opencode_dir.join("opencode.json"))?)?;
            assert_eq!(oc["model"], "anthropic/claude-sonnet-4-5");
            assert_eq!(oc["mcp"]["other"]["type"], "local");
            assert_eq!(oc["mcp"]["codeatlas"]["type"], "local");
            assert_eq!(oc["mcp"]["codeatlas"]["enabled"], true);
            assert_eq!(oc["mcp"]["codeatlas"]["command"][1], "serve");

            // Verify Codex preserved `model` and `[mcp_servers.other]`
            let codex_toml = fs::read_to_string(codex_dir.join("config.toml"))?;
            assert!(codex_toml.contains("model = \"gpt-5.3-codex\""));
            assert!(codex_toml.contains("[mcp_servers.other]"));
            assert!(codex_toml.contains("[mcp_servers.codeatlas]"));
            assert!(codex_toml.contains("args = ['serve']"));

            // Verify Claude Code preserved `numStartups` and `mcpServers.existing`
            let claude_json: Value =
                serde_json::from_str(&fs::read_to_string(home.join(".claude.json"))?)?;
            assert_eq!(claude_json["numStartups"], 42);
            assert!(claude_json["mcpServers"]["existing"].is_object());
            assert_eq!(claude_json["mcpServers"]["codeatlas"]["args"][0], "serve");

            // 2. Explicit VS Code setup writes `"servers"` schema
            let vs = configure_agent_clients("vscode", &fake_cli, false)?;
            assert_eq!(vs.len(), 1);
            assert!(vs[0].configured);
            let vs_json: Value = serde_json::from_str(&fs::read_to_string(&vs[0].config_path)?)?;
            assert_eq!(vs_json["servers"]["codeatlas"]["type"], "stdio");

            // 3. Global guides install and update inside markers without touching custom rules
            fs::write(
                codex_dir.join("AGENTS.md"),
                "# Personal Rules\n- Keep solutions simple.\n",
            )?;
            let guides = install_global_agent_guide("detected")?;
            assert!(guides.iter().any(|g| g.target == "codex" && g.updated));
            assert!(guides.iter().any(|g| g.target == "opencode" && g.updated));
            let agents_md = fs::read_to_string(codex_dir.join("AGENTS.md"))?;
            assert!(agents_md.contains("# Personal Rules"));
            assert!(agents_md.contains("<!-- codeatlas:begin -->"));
            assert!(agents_md.contains("When `codeatlas` MCP tools are available"));

            // 4. Shared registry roundtrip
            let sample_repo = temp.path().join("sample-repo");
            fs::create_dir_all(sample_repo.join(".codeatlas")).unwrap();
            fs::write(sample_repo.join(".codeatlas/index.db"), b"sqlite").unwrap();
            register_cli_indexed_project(&sample_repo);
            let indexed = registered_indexed_projects();
            assert_eq!(indexed, vec![project_root(&sample_repo)?]);

            Ok(())
        })();

        match prev_home {
            Some(v) => env::set_var("CODEATLAS_HOME_DIR", v),
            None => env::remove_var("CODEATLAS_HOME_DIR"),
        }
        match prev_cfg {
            Some(v) => env::set_var("CODEATLAS_CONFIG_DIR", v),
            None => env::remove_var("CODEATLAS_CONFIG_DIR"),
        }

        result.unwrap();
    }
}
