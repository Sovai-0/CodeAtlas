use super::*;
use anyhow::ensure;
use atlas_core::setup::{self, changes, AgentClient};

pub(super) fn run(args: &Args, fmt: &str, acf: bool, summary: bool) -> Result<()> {
    let start = std::time::Instant::now();
    let binary = setup::resolve_cli_binary();
    let mut overview = setup::setup_overview()?;
    let mut jobs = Vec::new();
    let mut projects = Vec::new();
    let mut uninstall = false;
    let (remove, dry, selection, global, local, path, apply) = match &args.command {
        Command::Setup {
            verify: false,
            client,
            dry_run,
            global_guide,
            add_path,
            apply,
        } => {
            let guides = global_guide.then_some(if client.eq_ignore_ascii_case("all") {
                "all"
            } else {
                "detected"
            });
            (
                false,
                *dry_run,
                Some(client.as_str()),
                guides,
                None,
                *add_path,
                apply.as_deref(),
            )
        }
        Command::Disconnect {
            client,
            global_guide,
            project_guide,
            path,
            dry_run,
            apply,
        } => {
            ensure!(
                client.is_some() || global_guide.is_some() || project_guide.is_some() || *path,
                "Choose --client, --global-guide, --project-guide or --path"
            );
            (
                true,
                *dry_run,
                client.as_deref(),
                global_guide.as_deref(),
                project_guide.as_deref(),
                *path,
                apply.as_deref(),
            )
        }
        Command::Uninstall { dry_run: true } => {
            uninstall = true;
            (
                true,
                true,
                Some("detected"),
                Some("detected"),
                None,
                true,
                None,
            )
        }
        _ => anyhow::bail!("Uninstall is read-only. Use uninstall --dry-run."),
    };
    if let Some(name) = selection {
        let ids = AgentClient::parse_selection(name)?;
        overview.clients.retain(|c| {
            if ids.is_empty() {
                c.detected
            } else {
                ids.iter().any(|id| id.id() == c.id)
            }
        });
        for c in &overview.clients {
            jobs.push(("mcp", c.id.as_str(), None));
        }
    } else {
        overview.clients.clear();
    }
    if let Some(name) = global {
        ensure!(
            matches!(name, "all" | "detected")
                || overview.global_guides.iter().any(|g| g.id == name),
            "Unknown global guide"
        );
        for g in &overview.global_guides {
            let newly_detected = !remove
                && overview
                    .clients
                    .iter()
                    .any(|c| c.id == g.id && matches!(g.id.as_str(), "codex" | "opencode"));
            if name == "all"
                || name == g.id
                || (name == "detected" && (g.detected || newly_detected))
            {
                jobs.push(("global", g.id.as_str(), None));
            }
        }
    }
    if let Some(name) = local {
        jobs.push((
            "project",
            name,
            Some(atlas_core::project_root(
                args.project.as_deref().unwrap_or(Path::new(".")),
            )?),
        ));
    }
    if uninstall {
        let mut roots: Vec<_> = setup::read_registered_projects()
            .into_iter()
            .map(|p| PathBuf::from(p.root))
            .collect();
        if let Some(p) = &args.project {
            roots.push(atlas_core::project_root(p)?);
        }
        roots.sort();
        roots.dedup();
        for root in roots {
            projects.push(json!({"root":root,"index":root.join(".codeatlas/index.db").is_file(),"memory":root.join(".codeatlas/memory").is_dir(),"retained":true}));
            if root.is_dir() {
                for name in ["agents", "claude", "gemini"] {
                    jobs.push(("project", name, Some(root.clone())));
                }
            }
        }
    }
    if path {
        jobs.push(("path", "cli", None));
    }
    ensure!(
        apply.is_none() || (!dry && jobs.len() == 1),
        "--apply requires exactly one target and no --dry-run"
    );
    let mut reports = vec![];
    let mut errors = vec![];
    for (kind, target, root) in jobs {
        let result = if apply.is_some() {
            changes::preview(kind, target, root.as_deref(), &binary, remove, apply)
        } else {
            changes::execute(kind, target, root.as_deref(), &binary, remove, dry)
        };
        match result {
            Ok(p) => {
                if !dry && p.action == "review" {
                    errors.push(format!("{kind} {target}: {}", p.diff));
                }
                reports.push(p);
            }
            Err(err) => errors.push(format!("{kind} {target}: {err}")),
        }
    }
    let mut clients = Vec::new();
    for mut c in overview.clients {
        if !dry {
            c.configured = setup::inspect_client_config(&c.id, &binary)?.state
                == setup::ConfigState::Recognized;
        }
        c.config = None;
        c.updated = reports.iter().any(|r| {
            r.kind == "mcp"
                && r.target == c.id
                && (r.updated || dry && matches!(r.action, "add" | "remove"))
        });
        clients.push(c);
    }
    let guides: Vec<_> = reports.iter().filter(|r| r.kind == "global").collect();
    let mut status = if path && !dry {
        setup::cli_path_status(&binary)?
    } else {
        overview.path
    };
    status.updated = reports.iter().any(|r| r.kind == "path" && r.updated);
    let hint=uninstall.then_some("Retain project data. Disconnect reviewed entries separately, stop Desktop and MCP, then use the OS uninstaller or remove the portable folder.");
    if summary {
        let mut text = format!(
            "Setup{} · {} · {} ms\n",
            if dry { " preview" } else { "" },
            binary.display(),
            start.elapsed().as_millis()
        );
        for p in &reports {
            text.push_str(&format!(
                "{} {} [{}] {}\n{}\n",
                p.kind, p.target, p.action, p.path, p.diff
            ));
        }
        for e in &errors {
            text.push_str(&format!("! {e}\n"));
        }
        text.push_str(if reports.is_empty() {
            "Next: select a client with --client codex"
        } else if dry {
            "Next: use --format json for review tokens, then --apply TOKEN"
        } else {
            "Next: run codeatlas setup --verify with the same --client selection"
        });
        print_raw(&text)?;
    } else if acf {
        let op = if uninstall {
            "uninstall"
        } else if remove {
            "disconnect"
        } else {
            "setup"
        };
        let mut text = format!("@atlas {op} binary={} dry_run={dry}\n", binary.display());
        for p in &reports {
            text.push_str(&format!(
                "- {} {} [{}] -> {}\n{}",
                p.kind, p.target, p.action, p.path, p.diff
            ));
            if dry && matches!(p.action, "add" | "remove") {
                text.push_str(&format!("\n  token={}", p.token));
            }
            text.push('\n');
        }
        for project in projects {
            text.push_str(&format!("{project}\n"));
        }
        for e in &errors {
            text.push_str(&format!("! {e}\n"));
        }
        if let Some(s) = hint {
            text.push_str(s);
        }
        print_raw(&text)?;
    } else {
        print_json_value(
            fmt,
            &json!({"binary":binary,"dry_run":dry,"clients":clients,"global_guides":guides,"path":status,"changes":reports,"errors":errors,"projects":projects,"hint":hint}),
        )?;
    }
    ensure!(
        errors.is_empty() || uninstall,
        "Some settings require review. See individual results above."
    );
    Ok(())
}
