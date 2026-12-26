use super::*;
use atlas_core::setup::{self, diagnostics, AgentClient, ConfigState};

fn quoted(path: &Path) -> String {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    return format!("'{}'", s.replace('\'', "''"));
    #[cfg(not(windows))]
    return format!("'{}'", s.replace('\'', "'\\''"));
}

pub fn index_hint(root: &Path) -> (Vec<PathBuf>, String) {
    let candidates = mcp::discover_child_indexes(root);
    let hint = if let Some(first) = candidates.first() {
        format!(
            "No index here. Indexed projects: {}. Try codeatlas status --project {}",
            candidates
                .iter()
                .map(|p| quoted(p))
                .collect::<Vec<_>>()
                .join(", "),
            quoted(first)
        )
    } else {
        format!("No index. Run codeatlas index --project {}", quoted(root))
    };
    (candidates, hint)
}

pub fn summary(root: &Path, output: &Value, ms: u128) -> Result<()> {
    let c = output.get("latest").unwrap_or(output);
    let bytes = atlas_core::index_dir(root)
        .join("index.db")
        .metadata()?
        .len();
    let warnings = c["warnings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut text = format!(
        "{} · revision {} · {} ms\n{} files · {} symbols · {} bytes (index.db) · {} warnings\n",
        root.display(),
        c["revision"],
        ms,
        c["files"],
        c["symbols"],
        bytes,
        warnings.len()
    );
    for warning in warnings.iter().take(3) {
        text.push_str(&format!("! {}\n", warning.as_str().unwrap_or_default()));
    }
    if warnings.len() > 3 {
        text.push_str("Use --format pretty for all warnings.\n");
    }
    text.push_str(&format!(
        "Next: codeatlas search main --project {}",
        quoted(root)
    ));
    print_raw(&text)
}

pub fn run(args: &Args, fmt: &str, human: bool) -> Result<()> {
    let root = atlas_core::project_root(args.project.as_deref().unwrap_or(Path::new(".")))?;
    let binary = std::env::current_exe()?;
    let mut report = json!({"root":root,"selection":if args.project.is_some(){"explicit"}else{"cwd"},
        "binary":binary,"version":env!("CARGO_PKG_VERSION")});
    let mut errors = Vec::<String>::new();
    let mut hints = Vec::<String>::new();
    if !matches!(args.command, Command::Setup { .. }) {
        let mut index =
            diagnostics::index_snapshot(&root).unwrap_or_else(|_| json!({"state":"invalid"}));
        index["path"] = json!(atlas_core::index_dir(&root).join("index.db"));
        index["date_utc"] = json!(index["indexed_at"]
            .as_i64()
            .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
            .map(|d| d.to_rfc3339()));
        match index["state"].as_str() {
            Some("missing") => {
                let (choices, hint) = index_hint(&root);
                if choices.len() > 1 {
                    index["state"] = json!("ambiguous");
                }
                index["candidates"] = json!(choices);
                errors.push(hint);
            }
            Some("invalid") => errors.push(format!(
                "Check index and manifest permissions. Back up data before running codeatlas index --project {}",
                quoted(&root)
            )),
            _ => (),
        }
        report["index"] = index;
        let m = atlas_core::git::memory_status(&root);
        if m.mode == "Unknown" || m.status == "unavailable" {
            errors.push("Check memory-mode.json and Git access in the project.".into());
        }
        report["memory"] = json!({"mode":m.mode,"path":m.path,"git":m.status,"tracked":m.tracked,"available":m.available});
        let auto = setup::read_registered_projects()
            .into_iter()
            .find(|p| Path::new(&p.root) == root)
            .map(|p| p.auto_update);
        report["auto_update"] = json!(auto);
        report["watcher"] = json!("unknown");
    }
    if let Command::Doctor { test_write } = args.command {
        let model = atlas_core::semantic::discover_model_dir();
        if model.is_none() {
            errors.push("Restore the bundled model or set CODEATLAS_MODEL_DIR.".into());
        }
        report["model"] =
            json!({"state":if model.is_some(){"present"}else{"missing"},"path":model});
        let access = diagnostics::directory_access(&root, test_write)
            .unwrap_or_else(|_| json!({"state":"error"}));
        match access["state"].as_str() {
            Some("unknown") => {
                hints.push("Use doctor --test-write to check temporary file creation.".into())
            }
            Some("writable") => (),
            _ => errors.push("Check directory permissions and free space for .codeatlas.".into()),
        }
        report["write"] = access;
    }
    if !matches!(args.command, Command::Status) {
        let verify = matches!(args.command, Command::Setup { .. });
        let ids = if let Command::Setup { client, .. } = &args.command {
            AgentClient::parse_selection(client)?
        } else {
            vec![]
        };
        let mut clients = Vec::new();
        for c in setup::inspect_agent_clients(&binary)? {
            let selected = if ids.is_empty() {
                c.detected
            } else {
                ids.iter().any(|id| id.id() == c.id)
            };
            if verify && !selected {
                continue;
            }
            let cfg = c.config.context("Missing inspection result")?;
            let mut row = json!({"client":c.id,"path":c.config_path,"state":cfg.state});
            let issue = match cfg.state {
                ConfigState::Missing => verify.then_some("Review setup --dry-run"),
                ConfigState::Disabled => verify.then_some("Enable the MCP entry"),
                ConfigState::Conflict => {
                    Some("Review the command and arguments against this CLI installation")
                }
                ConfigState::Error => Some("Check file permissions and syntax"),
                ConfigState::Recognized if cfg.resolved.is_none() => {
                    Some("Check PATH or set the absolute CLI path")
                }
                ConfigState::Recognized
                    if verify
                        && setup::resolve_cli_binary().canonicalize().ok()
                            != Some(binary.canonicalize()?) =>
                {
                    Some("Run verification with the installed codeatlas binary")
                }
                ConfigState::Recognized if verify => {
                    let server = setup::mcp_check::check(&root, &c.id, &cfg.revision)
                        .unwrap_or_else(|_| json!({"state":"error"}));
                    let issue = match server["state"].as_str() {
                        Some("responding") => {
                            if server["count"] == 0 {
                                hints.push(index_hint(&root).1);
                            }
                            None
                        }
                        Some("timeout") => Some("Check server startup time and retry"),
                        _ => Some("Check CLI version, permissions and settings, then retry"),
                    };
                    row["server"] = server;
                    issue
                }
                _ => None,
            };
            if let Some(problem) = issue {
                errors.push(format!("{}: {problem} ({})", c.id, c.config_path));
            }
            clients.push(row);
        }
        if verify && clients.is_empty() {
            errors.push(
                "No clients detected. Select --client codex or another installed client.".into(),
            );
        }
        report["clients"] = json!(clients);
    }
    let ok = errors.is_empty();
    report["errors"] = json!(errors);
    report["hints"] = json!(hints);
    report["ok"] = json!(ok);
    if human {
        print_report(&report, &hints, &errors)?;
    } else {
        print_json_value(fmt, &report)?;
    }
    anyhow::ensure!(ok, "Diagnostics failed. See recommendations above.");
    Ok(())
}

fn print_report(report: &Value, hints: &[String], errors: &[String]) -> Result<()> {
    let mut text = format!(
        "CodeAtlas {} · {}\n{} ({})\n",
        env!("CARGO_PKG_VERSION"),
        label(&report["binary"]),
        label(&report["root"]),
        label(&report["selection"])
    );
    fn label(v: &Value) -> &str {
        v.as_str().unwrap_or("unknown")
    }
    if let Some(i) = report.get("index") {
        text.push_str(&format!(
            "Index [{}] {}\n",
            label(&i["state"]),
            label(&i["path"])
        ));
        if let Some(rev) = i["revision"].as_u64() {
            text.push_str(&format!("Revision {rev} · {}\n", label(&i["date_utc"])));
        }
        let m = &report["memory"];
        text.push_str(&format!(
            "Memory {} · Git {}\nAuto-update {} · watcher unknown\n",
            label(&m["mode"]),
            label(&m["git"]),
            report["auto_update"]
                .as_bool()
                .map_or("unknown", |a| if a { "on" } else { "off" })
        ));
    }
    for key in ["model", "write"] {
        if let Some(v) = report.get(key) {
            text.push_str(&format!(
                "{} [{}] {}\n",
                key,
                label(&v["state"]),
                label(&v["path"])
            ));
        }
    }
    if let Some(rows) = report["clients"].as_array() {
        for row in rows {
            text.push_str(&format!(
                "{} [{}] {}\n",
                label(&row["client"]),
                label(&row["state"]),
                label(&row["path"])
            ));
            if let Some(s) = row.get("server") {
                text.push_str(&format!("  MCP {}", label(&s["state"])));
                if let Some(n) = s["count"].as_u64() {
                    text.push_str(&format!(
                        " {} · {n} tools · {} ms",
                        label(&s["version"]),
                        s["ms"]
                    ));
                }
                text.push('\n');
            }
        }
    }
    for h in hints.iter().chain(errors) {
        text.push_str(&format!("- {h}\n"));
    }
    print_raw(&text)
}
