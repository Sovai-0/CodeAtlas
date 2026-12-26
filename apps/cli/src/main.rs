mod diagnostics;
mod integrations;
mod mcp;

use anyhow::{Context, Result};
use atlas_core::{delta, format, handoff, memory, ContextLevel, GraphOptions, IndexJob, Relation};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

#[derive(Parser)]
#[command(
    name = "codeatlas",
    version,
    about = "Local AI Context Operating System for coding agents"
)]
struct Args {
    /// Project directory (defaults to the current directory). For `serve`, omit it to
    /// auto-detect the indexed workspace per chat.
    #[arg(long, global = true)]
    project: Option<PathBuf>,
    /// json (pipe default), pretty (indented JSON), acf/text (compact where supported).
    /// Terminal summaries for index, update, stats and setup unless specified.
    #[arg(long, global = true)]
    format: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the selected directory, last index revision and memory policy without updating.
    #[command(after_help = "Example: codeatlas status --project .")]
    Status,
    /// Check the CLI, model files, index and client settings without repairing them.
    #[command(after_help = "Example: codeatlas doctor --format pretty")]
    Doctor {
        /// Create and remove one temporary file to test directory access.
        #[arg(long)]
        test_write: bool,
    },
    /// Build or refresh the index and register this project with Desktop.
    #[command(after_help = "Example: codeatlas index --project .")]
    Index {
        /// Rebuild instead of reusing unchanged files.
        #[arg(long)]
        rebuild: bool,
    },
    /// Incrementally refresh the index without registering the project.
    #[command(after_help = "Example: codeatlas update --project .")]
    Update,
    /// Preview the optional project .gitignore rule for build tools.
    #[command(after_help = "Example: codeatlas git-ignore")]
    GitIgnore {
        /// Apply the preview using its token.
        #[arg(long)]
        apply: Option<String>,
    },
    /// Write graph and context JSONL files under .codeatlas for external analysis.
    #[command(after_help = "Example: codeatlas export")]
    Export,
    /// Show a project overview and graph coverage.
    #[command(after_help = "Example: codeatlas overview")]
    Overview,
    /// Find ranked matches without assembling a context pack.
    #[command(after_help = "Example: codeatlas search main --mode symbol")]
    Search {
        /// Identifier or natural-language query.
        query: String,
        /// all (hybrid), symbol or semantic.
        #[arg(long, default_value = "all")]
        mode: String,
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// Look up a symbol by name or ID.
    #[command(after_help = "Example: codeatlas symbol main")]
    Symbol { target: String },
    /// List direct dependencies of a target.
    #[command(after_help = "Example: codeatlas dependencies main")]
    Dependencies { target: String },
    /// Find direct callers of a function.
    #[command(after_help = "Example: codeatlas callers main")]
    Callers { target: String },
    /// Find functions called by a target.
    #[command(after_help = "Example: codeatlas callees main")]
    Callees { target: String },
    /// Trace execution from a target across calls.
    #[command(after_help = "Example: codeatlas flow main --depth 3")]
    Flow {
        target: String,
        #[arg(long, default_value_t = 3)]
        depth: usize,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Find code that may be affected by changing a target.
    #[command(after_help = "Example: codeatlas impact main --depth 2")]
    Impact {
        target: String,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Build ranked context with a token budget and optional session history.
    #[command(after_help = "Example: codeatlas context main --level L2 --format acf")]
    Context {
        /// Short task description, path or identifier.
        query: String,
        /// L0 map, L1 targets, L2 graph, L3 slices, L4 full.
        #[arg(long, default_value = "L2")]
        level: String,
        /// BPE budget by level (450, 750, 1200, 2800, 8000). One coordinate may exceed a tiny positive budget.
        #[arg(long)]
        max_tokens: Option<usize>,
        /// Persist delivery history under this ID.
        #[arg(long)]
        session: Option<String>,
        /// Include changes after this revision.
        #[arg(long)]
        since_rev: Option<u64>,
    },
    /// Compare files and symbols since a revision or a saved session.
    #[command(after_help = "Example: codeatlas delta --since-rev 1")]
    Delta {
        /// Explicit base revision, overrides session history. Fallback is the previous revision.
        #[arg(long)]
        since_rev: Option<u64>,
        /// Use this session's last revision when available.
        #[arg(long)]
        session: Option<String>,
    },
    /// Read project notes, inspect Git exposure or record a decision, fix, issue or rule.
    #[command(
        after_help = "Example: codeatlas memory record --kind decision --title Storage --summary SQLite"
    )]
    Memory {
        /// list (read notes), status (Git), record/add (write) or search (rank matches).
        action: String,
        /// decision (choice), solved_bug (fix), known_issue (open problem), convention (rule).
        #[arg(long, default_value = "decision")]
        kind: String,
        /// Search text, empty by default.
        #[arg(long)]
        query: Option<String>,
        /// Note title (default Note).
        #[arg(long)]
        title: Option<String>,
        /// Note text (default empty).
        #[arg(long)]
        summary: Option<String>,
        /// Related file or symbol, repeat for multiple anchors.
        #[arg(long)]
        anchor: Vec<String>,
    },
    /// Manage local tasks and their ownership.
    #[command(after_help = "Example: codeatlas handoff create --title Review")]
    Handoff {
        /// list, create, get, claim or complete.
        action: String,
        /// Existing task ID for get, claim or complete.
        #[arg(long)]
        task_id: Option<String>,
        /// Task title (default Task).
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "worker")]
        role: String,
        #[arg(long)]
        goal: Option<String>,
        /// Repeat for each project path.
        #[arg(long)]
        scope: Vec<String>,
        /// Agent name (defaults to cli on create).
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        summary: Option<String>,
    },
    /// Explain an indexed target and its relationships.
    #[command(after_help = "Example: codeatlas explain main")]
    Explain { target: String },
    /// List recent indexing revisions, newest first.
    #[command(after_help = "Example: codeatlas changes --limit 5")]
    Changes {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show index size, counts and latest benchmark metrics.
    #[command(after_help = "Example: codeatlas stats --format pretty")]
    Stats,
    /// Run the MCP server over stdio, reserving stdout for JSON-RPC.
    #[command(after_help = "Example: codeatlas serve --project .")]
    Serve,
    /// Inspect a graph view around an optional target.
    #[command(after_help = "Example: codeatlas graph calls --center main")]
    Graph {
        /// files, dependencies, calls, architecture, dataflow, api, impact or tests.
        kind: String,
        #[arg(long)]
        center: Option<String>,
        #[arg(long, default_value_t = 1)]
        depth: usize,
        #[arg(long, default_value_t = 120)]
        limit: usize,
    },
    /// Read a project file or an inclusive line range.
    #[command(after_help = "Example: codeatlas source src/main.rs --start-line 1 --end-line 20")]
    Source {
        /// Project-relative path.
        path: String,
        /// First line (default 1).
        #[arg(long)]
        start_line: Option<u32>,
        /// Last line inclusive (120 lines by default, at most 500).
        #[arg(long)]
        end_line: Option<u32>,
    },
    /// Run JSON retrieval cases and save local benchmark metrics.
    #[command(after_help = "Example: codeatlas benchmark --cases cases.json")]
    Benchmark {
        /// Path to a JSON array of benchmark cases.
        #[arg(long)]
        cases: PathBuf,
        #[arg(long, default_value_t = 1_500)]
        max_tokens: usize,
    },
    /// Insert a marked workflow block into project or global instructions.
    #[command(after_help = "Example: codeatlas install-guide agents --confirm")]
    InstallGuide {
        /// Guide target: `agents` (AGENTS.md), `claude` (CLAUDE.md), `gemini` (GEMINI.md),
        /// or with `--global`: `codex`, `claude`, `opencode`, `gemini`, `detected`, `all`.
        #[arg(default_value = "agents")]
        target: String,
        #[arg(long, required = true)]
        confirm: bool,
        /// Install into the agent's global user rules (~/.codex/AGENTS.md, ~/.claude/CLAUDE.md, etc.)
        #[arg(long)]
        global: bool,
    },
    /// Configure global MCP entries or verify an existing installation.
    #[command(after_help = "Example: codeatlas setup --verify --client codex")]
    Setup {
        /// Check selected configs and the trusted MCP server without installing anything.
        #[arg(long, conflicts_with_all=["apply","global_guide","add_path","dry_run"])]
        verify: bool,
        /// Target client: `detected` (default), `all`, `opencode`, `codex`, `claude`, `antigravity`, `cursor`, `windsurf`, `vscode`, `claude-desktop`
        #[arg(long, default_value = "detected")]
        client: String,
        /// Preview which client configs would be updated without writing files
        #[arg(long)]
        dry_run: bool,
        /// Also install the marked CodeAtlas workflow block into detected global agent instruction files
        #[arg(long)]
        global_guide: bool,
        /// Also add the `codeatlas` CLI binary to your user PATH
        #[arg(long)]
        add_path: bool,
        /// Apply one reviewed change using the token from --dry-run
        #[arg(long)]
        apply: Option<String>,
    },
    /// Remove only verified CodeAtlas integrations
    #[command(after_help = "Example: codeatlas disconnect --client codex --dry-run")]
    Disconnect {
        /// detected, all, opencode, codex, claude, antigravity, cursor, windsurf, vscode or claude-desktop.
        #[arg(long)]
        client: Option<String>,
        /// Global guide ID (codex, claude, gemini, opencode)
        #[arg(long)]
        global_guide: Option<String>,
        /// Local guide (agents, claude, gemini) in --project
        #[arg(long)]
        project_guide: Option<String>,
        /// Remove the owned user PATH entry or symlink
        #[arg(long)]
        path: bool,
        /// Preview removal without writing.
        #[arg(long)]
        dry_run: bool,
        /// Recheck a single dry-run token
        #[arg(long)]
        apply: Option<String>,
    },
    /// Inventory integrations and retained data before uninstalling via the OS
    #[command(after_help = "Example: codeatlas uninstall --dry-run")]
    Uninstall {
        /// List affected integrations and retained project data. Required.
        #[arg(long, required = true)]
        dry_run: bool,
    },
    /// Check or add the `codeatlas` CLI binary to your user PATH
    #[command(after_help = "Example: codeatlas path")]
    Path {
        /// Add `codeatlas` to user PATH (Windows HKCU\Environment\Path or ~/.local/bin/codeatlas symlink)
        #[arg(long)]
        install: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let result = run().await;
    atlas_core::activity::flush();
    result
}

async fn run() -> Result<()> {
    let args = Args::parse();
    let summary = args.format.is_none() && io::stdout().is_terminal();
    let fmt = args
        .format
        .as_deref()
        .unwrap_or("json")
        .trim()
        .to_ascii_lowercase();
    let start = std::time::Instant::now();
    let want_acf = fmt == "acf" || fmt == "text";

    match &args.command {
        Command::Serve => {
            let explicit = args
                .project
                .as_deref()
                .map(atlas_core::project_root)
                .transpose()?;
            return mcp::serve(explicit).await;
        }
        Command::Status | Command::Doctor { .. } | Command::Setup { verify: true, .. } => {
            return diagnostics::run(&args, &fmt, want_acf || summary);
        }
        Command::Setup { .. } | Command::Disconnect { .. } | Command::Uninstall { .. } => {
            return integrations::run(
                &args,
                &fmt,
                want_acf,
                summary && matches!(args.command, Command::Setup { .. }),
            );
        }
        Command::Path { install } => {
            let cli_bin = atlas_core::setup::resolve_cli_binary();
            let status = if *install {
                atlas_core::setup::install_cli_to_path(&cli_bin)?
            } else {
                atlas_core::setup::cli_path_status(&cli_bin)?
            };
            if want_acf {
                let mut text = format!(
                    "@atlas path in_path={} updated={} entry={}\n",
                    status.in_path, status.updated, status.install_entry
                );
                if let Some(hint) = &status.hint {
                    text.push_str(&format!("hint: {hint}\n"));
                }
                return print_raw(&text);
            }
            return print_json_value(&fmt, &serde_json::to_value(status)?);
        }
        Command::InstallGuide {
            target,
            confirm,
            global: true,
        } => {
            if !*confirm {
                anyhow::bail!("Use --confirm to add the CodeAtlas block");
            }
            let installed = atlas_core::setup::install_global_agent_guide(target)?;
            return print_json_value(&fmt, &serde_json::to_value(installed)?);
        }
        _ => {}
    }

    let root = atlas_core::project_root(args.project.as_deref().unwrap_or(Path::new(".")))?;

    if !atlas_core::has_index(&root)
        && matches!(
            args.command,
            Command::Stats
                | Command::Source { .. }
                | Command::Delta { .. }
                | Command::Search { .. }
                | Command::Context { .. }
                | Command::Symbol { .. }
                | Command::Dependencies { .. }
                | Command::Callers { .. }
                | Command::Callees { .. }
                | Command::Flow { .. }
                | Command::Impact { .. }
                | Command::Graph { .. }
                | Command::Changes { .. }
                | Command::Explain { .. }
                | Command::Export
                | Command::Overview
                | Command::Benchmark { .. }
        )
    {
        anyhow::bail!("{}", diagnostics::index_hint(&root).1);
    }
    let summarize = summary
        && matches!(
            args.command,
            Command::Index { .. } | Command::Update | Command::Stats
        );
    let output = match args.command {
        Command::Status | Command::Doctor { .. } => unreachable!("handled above"),
        Command::Serve
        | Command::Setup { .. }
        | Command::Path { .. }
        | Command::Disconnect { .. }
        | Command::Uninstall { .. } => {
            unreachable!("handled above")
        }
        Command::Index { rebuild } => {
            let change = refresh(&root, rebuild, true)?;
            atlas_core::setup::register_cli_indexed_project(&root);
            serde_json::to_value(change)?
        }
        Command::Update => serde_json::to_value(refresh(&root, false, true)?)?,
        Command::GitIgnore { apply } => {
            serde_json::to_value(atlas_core::git::root_ignore(&root, apply.as_deref())?)?
        }
        Command::Export => atlas_core::export_jsonl(&root)?,
        Command::Overview => serde_json::to_value(atlas_core::overview(&root)?)?,
        Command::Search { query, mode, limit } => {
            let hits = atlas_core::search_filtered(&root, &query, &mode, limit)?;
            if want_acf {
                let rev = latest_rev(&root);
                return print_raw(&format::render_search_acf(rev, &hits));
            }
            envelope(&root, hits)?
        }
        Command::Symbol { target } => envelope(&root, symbol(&root, &target)?)?,
        Command::Dependencies { target } => envelope(
            &root,
            atlas_core::related(&root, &target, Relation::Dependencies, 1, 100)?,
        )?,
        Command::Callers { target } => envelope(
            &root,
            atlas_core::related(&root, &target, Relation::Callers, 1, 100)?,
        )?,
        Command::Callees { target } => envelope(
            &root,
            atlas_core::related(&root, &target, Relation::Callees, 1, 100)?,
        )?,
        Command::Flow {
            target,
            depth,
            limit,
        } => {
            let (rev, slice) = atlas_core::inspect_flow(&root, &target, depth, limit)?;
            if want_acf {
                return print_raw(&format::render_flow_acf(rev, &slice));
            }
            envelope(&root, slice)?
        }
        Command::Impact { target, depth } => {
            let g = atlas_core::related(&root, &target, Relation::Impact, depth, 100)?;
            if want_acf {
                return print_raw(&format::render_graph_acf(
                    latest_rev(&root),
                    "impact",
                    &target,
                    &g,
                ));
            }
            envelope(&root, g)?
        }
        Command::Context {
            query,
            level,
            max_tokens,
            session,
            since_rev,
        } => {
            let lvl = ContextLevel::parse(Some(&level));
            let budget = max_tokens.unwrap_or_else(|| lvl.default_budget());
            if want_acf {
                let pack = atlas_core::build_context_pack(
                    &root,
                    &query,
                    lvl,
                    budget,
                    session.as_deref(),
                    since_rev,
                    &[],
                )?;
                return print_raw(&format::render_context_acf(&pack));
            }
            if session.is_some() || since_rev.is_some() || lvl != ContextLevel::L2 {
                serde_json::to_value(atlas_core::build_context_pack(
                    &root,
                    &query,
                    lvl,
                    budget,
                    session.as_deref(),
                    since_rev,
                    &[],
                )?)?
            } else {
                serde_json::to_value(atlas_core::context(&root, &query, budget)?)?
            }
        }
        Command::Delta { since_rev, session } => {
            let d = delta::compute_delta(&root, since_rev, session.as_deref())?;
            if want_acf {
                return print_raw(&format::render_delta_acf(&d));
            }
            serde_json::to_value(d)?
        }
        Command::Memory {
            action,
            kind,
            query,
            title,
            summary,
            anchor,
        } => match action.as_str() {
            "status" => serde_json::to_value(atlas_core::git::memory_status(&root))?,
            "record" | "add" => memory::record(
                &root,
                memory::RecordMemoryInput {
                    kind,
                    title: title.unwrap_or_else(|| "Note".into()),
                    summary: summary.unwrap_or_default(),
                    details: String::new(),
                    anchors: anchor,
                    tags: Vec::new(),
                    agent: "cli".into(),
                },
            )?,
            "search" => {
                let hits = memory::search_memory(
                    &root,
                    None,
                    query.as_deref().unwrap_or(""),
                    &anchor,
                    10,
                )?;
                if want_acf {
                    return print_raw(&format::render_memory_acf(&hits, &[], None));
                }
                serde_json::to_value(hits)?
            }
            _ => {
                let entries = memory::read_all_entries(&root)?;
                let conv = memory::read_conventions(&root).ok();
                if want_acf {
                    return print_raw(&format::render_memory_acf(&[], &entries, conv.as_ref()));
                }
                json!({"conventions": conv, "entries": entries})
            }
        },
        Command::Handoff {
            action,
            task_id,
            title,
            role,
            goal,
            scope,
            agent,
            summary,
        } => match action.as_str() {
            "create" => {
                let task = handoff::create_task(
                    &root,
                    handoff::CreateTaskInput {
                        title: title.unwrap_or_else(|| "Task".into()),
                        role,
                        goal: goal.unwrap_or_default(),
                        constraints: Vec::new(),
                        scope_paths: scope,
                        depends_on: Vec::new(),
                        created_by: agent.unwrap_or_else(|| "cli".into()),
                        max_tokens: 1_000,
                    },
                )?;
                if want_acf {
                    return print_raw(&format::render_handoff_acf(&task, None, &[]));
                }
                serde_json::to_value(task)?
            }
            "claim" | "get" => {
                let (task, d, locks) = handoff::claim_or_get_task(
                    &root,
                    task_id.as_deref().unwrap_or(""),
                    agent.as_deref(),
                    action == "claim",
                )?;
                if want_acf {
                    return print_raw(&format::render_handoff_acf(&task, d.as_ref(), &locks));
                }
                json!({"task": task, "delta": d, "lock_conflicts": locks})
            }
            "complete" => handoff::complete_task(
                &root,
                task_id.as_deref().unwrap_or(""),
                summary.as_deref().unwrap_or(""),
                None,
            )?,
            _ => json!({
                "tasks": handoff::read_tasks(&root)?,
                "locks": handoff::read_locks(&root)?,
            }),
        },
        Command::Explain { target } => envelope(&root, explain(&root, &target)?)?,
        Command::Changes { limit } => serde_json::to_value(atlas_core::changes(&root, limit)?)?,
        Command::Stats => atlas_core::metrics(&root)?,
        Command::Graph {
            kind,
            center,
            depth,
            limit,
        } => envelope(
            &root,
            atlas_core::graph(
                &root,
                GraphOptions {
                    kind,
                    center,
                    depth: Some(depth),
                    limit: Some(limit),
                    ..GraphOptions::default()
                },
            )?,
        )?,
        Command::Source {
            path,
            start_line,
            end_line,
        } => envelope(
            &root,
            atlas_core::source(&root, &path, start_line, end_line)?,
        )?,
        Command::Benchmark { cases, max_tokens } => {
            let bytes = std::fs::read(&cases)
                .with_context(|| format!("Could not read {}", cases.display()))?;
            let cases: Vec<atlas_core::BenchmarkCase> = serde_json::from_slice(&bytes)?;
            let report = atlas_core::benchmark(&root, &cases, max_tokens)?;
            atlas_core::write_benchmark(&root, &report)?;
            report
        }
        Command::InstallGuide {
            target,
            confirm,
            global: false,
        } => {
            if !confirm {
                anyhow::bail!("Use --confirm to add the CodeAtlas block");
            }
            serde_json::to_value(atlas_core::install_agent_guide(&root, &target)?)?
        }
        Command::InstallGuide { global: true, .. } => unreachable!("handled above"),
    };

    if summarize {
        return diagnostics::summary(&root, &output, start.elapsed().as_millis());
    }
    print_json_value(&fmt, &output)
}

fn print_json_value(fmt: &str, output: &Value) -> Result<()> {
    let mut stdout = io::stdout().lock();
    if fmt == "pretty" {
        serde_json::to_writer_pretty(&mut stdout, output)?;
    } else {
        // Compact single-line JSON by default to save agent tokens in CLI mode too!
        serde_json::to_writer(&mut stdout, output)?;
    }
    writeln!(stdout)?;
    Ok(())
}

fn print_raw(text: &str) -> Result<()> {
    let mut stdout = io::stdout().lock();
    write!(stdout, "{text}")?;
    if !text.is_empty() && !text.ends_with('\n') {
        writeln!(stdout)?;
    }
    Ok(())
}

fn latest_rev(root: &Path) -> u64 {
    atlas_core::changes(root, 1)
        .ok()
        .and_then(|mut c| c.pop())
        .map_or(0, |c| c.revision)
}

pub(crate) fn refresh(root: &Path, rebuild: bool, interactive: bool) -> Result<atlas_core::Change> {
    let cancelled = AtomicBool::new(false);
    let show = interactive && io::stderr().is_terminal();
    progress_refresh(root, rebuild, &cancelled, show)
}

pub(crate) fn progress_refresh(
    root: &Path,
    rebuild: bool,
    cancelled: &AtomicBool,
    show: bool,
) -> Result<atlas_core::Change> {
    atlas_core::update(
        root,
        IndexJob {
            cancelled,
            rebuild,
            progress: &|progress| {
                if show {
                    eprintln!(
                        "{} {}/{} {}",
                        progress.phase, progress.current, progress.total, progress.message
                    );
                }
            },
        },
    )
}

pub(crate) fn envelope(root: &Path, data: impl serde::Serialize) -> Result<Value> {
    let revision = atlas_core::changes(root, 1)?
        .pop()
        .context("Index is not ready")?;
    Ok(json!({"revision": revision.revision, "indexed_at": revision.indexed_at, "result": data}))
}

pub(crate) fn symbol(root: &Path, target: &str) -> Result<Value> {
    let node = atlas_core::get_node(root, target)?;
    let excerpt = if node.kind == "module" {
        None
    } else {
        Some(atlas_core::source(
            root,
            &node.span.path,
            Some(node.span.start_line.max(1)),
            Some(
                node.span
                    .end_line
                    .min(node.span.start_line.saturating_add(24)),
            ),
        )?)
    };
    Ok(json!({"node": node, "source": excerpt}))
}

pub(crate) fn explain(root: &Path, target: &str) -> Result<Value> {
    let node = atlas_core::get_node(root, target)?;
    let kind = if node.kind == "module" {
        "architecture"
    } else {
        "impact"
    };
    let graph = atlas_core::graph(
        root,
        GraphOptions {
            kind: kind.into(),
            center: Some(node.id.clone()),
            depth: Some(1),
            limit: Some(35),
            ..GraphOptions::default()
        },
    )?;
    Ok(json!({"node": node, "relationships": graph}))
}
