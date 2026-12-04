use crate::{explain, progress_refresh, symbol};
use anyhow::Result;
use atlas_core::{delta, format, handoff, memory, ContextLevel, Relation};
use rmcp::{
    handler::server::wrapper::Parameters, schemars, service::RequestContext, tool, tool_handler,
    tool_router, transport::stdio, ErrorData, RoleServer, ServerHandler, ServiceExt,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ContextArgs {
    /// Task description, bug symptom (any language), symbol, or path.
    query: String,
    /// Detail level: L0 (map), L1 (targets), L2 (targets+graph, default), L3 (+code slices), L4 (full).
    level: Option<String>,
    /// BPE token budget (defaults to level target, e.g. 1200 for L2).
    max_tokens: Option<usize>,
    /// Agent/session identifier to enable automatic Delta Context across turns.
    session_id: Option<String>,
    /// Optional explicit revision for delta attachment.
    since_rev: Option<u64>,
    /// Optional path prefixes to restrict scope.
    scope_paths: Option<Vec<String>>,
    /// Output format: "acf" (compact text, default) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct InspectArgs {
    /// Stable node ID, symbol name, route, or project-relative file path.
    target: String,
    /// Mode: "impact" (default), "flow", "symbol", "callers", "callees", "deps", "tests", or "module".
    mode: Option<String>,
    depth: Option<usize>,
    limit: Option<usize>,
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SearchArgs {
    /// Symbol name, natural-language query, or code phrase.
    query: String,
    /// Search mode: "all" (hybrid RRF, default), "symbol", or "semantic".
    mode: Option<String>,
    limit: Option<usize>,
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DeltaArgs {
    /// Base index revision (optional if session_id was previously registered).
    since_rev: Option<u64>,
    /// Session ID to check last delivered revision watermark.
    session_id: Option<String>,
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct MemoryArgs {
    /// Action: "search", "record", "list", or "archive".
    action: String,
    /// Memory kind (for record): "decision", "solved_bug", "known_issue", or "convention".
    kind: Option<String>,
    query: Option<String>,
    title: Option<String>,
    summary: Option<String>,
    details: Option<String>,
    /// Linked symbol names, node IDs, or file paths for staleness verification.
    anchors: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    id: Option<String>,
    agent: Option<String>,
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HandoffArgs {
    /// Action: "create", "get", "claim", "complete", or "list".
    action: String,
    task_id: Option<String>,
    title: Option<String>,
    role: Option<String>,
    goal: Option<String>,
    constraints: Option<Vec<String>>,
    scope_paths: Option<Vec<String>>,
    depends_on: Option<Vec<String>>,
    agent: Option<String>,
    summary: Option<String>,
    decision: Option<String>,
    max_tokens: Option<usize>,
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RefreshArgs {
    rebuild: Option<bool>,
    format: Option<String>,
}

#[derive(Clone)]
struct Atlas {
    root: PathBuf,
}

pub async fn serve(root: PathBuf) -> Result<()> {
    Atlas { root }.serve(stdio()).await?.waiting().await?;
    Ok(())
}

type ToolResult = std::result::Result<String, ErrorData>;

fn text_ok(body: String) -> ToolResult {
    Ok(body)
}

fn err_data(error: impl std::fmt::Display) -> ErrorData {
    ErrorData::internal_error(format!("{error:#}"), None)
}

fn wants_json(fmt: Option<&str>) -> bool {
    fmt.is_some_and(|f| f.trim().eq_ignore_ascii_case("json"))
}

#[tool_router]
impl Atlas {
    #[tool(
        description = "Primary context tool: returns progressive L0-L4 task context (ranked file:line spans, symbol signatures, call/test graph, project memory, and session delta) within a strict BPE token budget"
    )]
    fn atlas_context(&self, Parameters(args): Parameters<ContextArgs>) -> ToolResult {
        let level = ContextLevel::parse(args.level.as_deref());
        let budget = args.max_tokens.unwrap_or_else(|| level.default_budget());
        let scopes = args.scope_paths.unwrap_or_default();
        let pack = atlas_core::build_context_pack(
            &self.root,
            &args.query,
            level,
            budget,
            args.session_id.as_deref(),
            args.since_rev,
            &scopes,
        )
        .map_err(err_data)?;

        if wants_json(args.format.as_deref()) {
            let s = serde_json::to_string(&pack).map_err(err_data)?;
            text_ok(s)
        } else {
            text_ok(format::render_context_acf(&pack))
        }
    }

    #[tool(
        description = "Inspect a symbol, file, route, or module: trace feature execution flow (mode='flow'), change impact ('impact'), definition ('symbol'), callers, callees, deps, or tests"
    )]
    fn atlas_inspect(&self, Parameters(args): Parameters<InspectArgs>) -> ToolResult {
        let mode = args
            .mode
            .as_deref()
            .unwrap_or("impact")
            .trim()
            .to_ascii_lowercase();
        let json_out = wants_json(args.format.as_deref());

        match mode.as_str() {
            "symbol" | "def" => {
                let data = symbol(&self.root, &args.target).map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&data).map_err(err_data)?)
                } else {
                    let node = &data["node"];
                    let path = node["span"]["path"].as_str().unwrap_or("");
                    let s = node["span"]["start_line"].as_u64().unwrap_or(1);
                    let e = node["span"]["end_line"].as_u64().unwrap_or(1);
                    let kind = node["kind"].as_str().unwrap_or("");
                    let sig = node["metadata"]["signature"]
                        .as_str()
                        .or_else(|| node["name"].as_str())
                        .unwrap_or("");
                    let mut out = format!("@atlas symbol {path}:{s}-{e} [{kind}] {sig}\n");
                    if let Some(doc) = node["metadata"]["doc"].as_str().filter(|d| !d.is_empty()) {
                        out.push_str(&format!("# {doc}\n"));
                    }
                    if let Some(code) = data["source"]["text"].as_str() {
                        out.push_str("```code\n");
                        out.push_str(code);
                        out.push_str("\n```\n");
                    }
                    text_ok(out)
                }
            }
            "module" => {
                let data = explain(&self.root, &args.target).map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&data).map_err(err_data)?)
                } else {
                    let graph: atlas_contract::Graph =
                        serde_json::from_value(data["relationships"].clone()).map_err(err_data)?;
                    let rev = atlas_core::changes(&self.root, 1)
                        .ok()
                        .and_then(|mut c| c.pop())
                        .map_or(0, |c| c.revision);
                    text_ok(format::render_graph_acf(
                        rev,
                        "module",
                        &args.target,
                        &graph,
                    ))
                }
            }
            "flow" | "trace" => {
                let (rev, slice) = atlas_core::inspect_flow(
                    &self.root,
                    &args.target,
                    args.depth.unwrap_or(3),
                    args.limit.unwrap_or(30),
                )
                .map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&slice).map_err(err_data)?)
                } else {
                    text_ok(format::render_flow_acf(rev, &slice))
                }
            }
            other => {
                let (rel, default_depth) = match other {
                    "callers" => (Relation::Callers, 1),
                    "callees" => (Relation::Callees, 1),
                    "deps" | "dependencies" => (Relation::Dependencies, 1),
                    "tests" => (Relation::Tests, 2),
                    _ => (Relation::Impact, 2),
                };
                let graph = atlas_core::related(
                    &self.root,
                    &args.target,
                    rel,
                    args.depth.unwrap_or(default_depth),
                    args.limit.unwrap_or(28).min(80),
                )
                .map_err(err_data)?;
                let rev = atlas_core::changes(&self.root, 1)
                    .ok()
                    .and_then(|mut c| c.pop())
                    .map_or(0, |c| c.revision);
                if json_out {
                    text_ok(serde_json::to_string(&graph).map_err(err_data)?)
                } else {
                    text_ok(format::render_graph_acf(rev, other, &args.target, &graph))
                }
            }
        }
    }

    #[tool(
        description = "Fast hybrid RRF search across symbols, AST FTS5, and local multilingual embeddings without returning bloated snippets"
    )]
    fn atlas_search(&self, Parameters(args): Parameters<SearchArgs>) -> ToolResult {
        let limit = args.limit.unwrap_or(12).clamp(1, 40);
        let mode = args.mode.as_deref().unwrap_or("all");
        let hits =
            atlas_core::search_filtered(&self.root, &args.query, mode, limit).map_err(err_data)?;
        let rev = atlas_core::changes(&self.root, 1)
            .ok()
            .and_then(|mut c| c.pop())
            .map_or(0, |c| c.revision);
        if wants_json(args.format.as_deref()) {
            text_ok(
                serde_json::to_string(&json!({"revision": rev, "hits": hits})).map_err(err_data)?,
            )
        } else {
            text_ok(format::render_search_acf(rev, &hits))
        }
    }

    #[tool(
        description = "Return only AST symbol, signature, architecture, and test changes since a revision or agent session watermark"
    )]
    fn atlas_delta(&self, Parameters(args): Parameters<DeltaArgs>) -> ToolResult {
        let report = delta::compute_delta(&self.root, args.since_rev, args.session_id.as_deref())
            .map_err(err_data)?;
        if wants_json(args.format.as_deref()) {
            text_ok(serde_json::to_string(&report).map_err(err_data)?)
        } else {
            text_ok(format::render_delta_acf(&report))
        }
    }

    #[tool(
        description = "Read or record persistent project memory (decisions, solved_bugs, known_issues, conventions) with automatic symbol anchor staleness checks"
    )]
    fn atlas_memory(&self, Parameters(args): Parameters<MemoryArgs>) -> ToolResult {
        let action = args.action.trim().to_ascii_lowercase();
        let json_out = wants_json(args.format.as_deref());
        match action.as_str() {
            "record" | "add" => {
                let recorded = memory::record(
                    &self.root,
                    memory::RecordMemoryInput {
                        kind: args.kind.unwrap_or_else(|| "decision".into()),
                        title: args.title.unwrap_or_else(|| "Note".into()),
                        summary: args.summary.unwrap_or_default(),
                        details: args.details.unwrap_or_default(),
                        anchors: args.anchors.unwrap_or_default(),
                        tags: args.tags.unwrap_or_default(),
                        agent: args.agent.unwrap_or_else(|| "agent".into()),
                    },
                )
                .map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&recorded).map_err(err_data)?)
                } else {
                    let id = recorded["id"].as_str().unwrap_or("convention");
                    text_ok(format!("@atlas memory recorded id={id}\n"))
                }
            }
            "archive" | "resolve" => {
                let id = args.id.as_deref().unwrap_or("");
                let updated =
                    memory::update_status(&self.root, id, "archived").map_err(err_data)?;
                text_ok(format!("@atlas memory archived id={}\n", updated.id))
            }
            "search" => {
                let q = args.query.unwrap_or_default();
                let anchors = args.anchors.unwrap_or_default();
                let hits =
                    memory::search_memory(&self.root, None, &q, &anchors, 10).map_err(err_data)?;
                let conv = memory::read_conventions(&self.root).ok();
                if json_out {
                    text_ok(serde_json::to_string(&hits).map_err(err_data)?)
                } else {
                    text_ok(format::render_memory_acf(&hits, &[], conv.as_ref()))
                }
            }
            _ => {
                let entries = memory::read_all_entries(&self.root).map_err(err_data)?;
                let conv = memory::read_conventions(&self.root).ok();
                if json_out {
                    text_ok(
                        serde_json::to_string(&json!({"conventions": conv, "entries": entries}))
                            .map_err(err_data)?,
                    )
                } else {
                    text_ok(format::render_memory_acf(&[], &entries, conv.as_ref()))
                }
            }
        }
    }

    #[tool(
        description = "Coordinate tasks and pre-packaged scoped context across agents (Codex, Antigravity, Claude Code) with file lock tracking"
    )]
    fn atlas_handoff(&self, Parameters(args): Parameters<HandoffArgs>) -> ToolResult {
        let action = args.action.trim().to_ascii_lowercase();
        let json_out = wants_json(args.format.as_deref());
        match action.as_str() {
            "create" => {
                let task = handoff::create_task(
                    &self.root,
                    handoff::CreateTaskInput {
                        title: args.title.unwrap_or_else(|| "Subtask".into()),
                        role: args.role.unwrap_or_else(|| "worker".into()),
                        goal: args.goal.unwrap_or_default(),
                        constraints: args.constraints.unwrap_or_default(),
                        scope_paths: args.scope_paths.unwrap_or_default(),
                        depends_on: args.depends_on.unwrap_or_default(),
                        created_by: args.agent.unwrap_or_else(|| "orchestrator".into()),
                        max_tokens: args.max_tokens.unwrap_or(1_000),
                    },
                )
                .map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&task).map_err(err_data)?)
                } else {
                    text_ok(format::render_handoff_acf(&task, None, &[]))
                }
            }
            "claim" | "get" => {
                let id = args.task_id.as_deref().unwrap_or("");
                let (task, task_delta, conflicts) = handoff::claim_or_get_task(
                    &self.root,
                    id,
                    args.agent.as_deref(),
                    action == "claim",
                )
                .map_err(err_data)?;
                if json_out {
                    text_ok(
                        serde_json::to_string(&json!({
                            "task": task,
                            "delta": task_delta,
                            "lock_conflicts": conflicts,
                        }))
                        .map_err(err_data)?,
                    )
                } else {
                    text_ok(format::render_handoff_acf(
                        &task,
                        task_delta.as_ref(),
                        &conflicts,
                    ))
                }
            }
            "complete" | "done" => {
                let id = args.task_id.as_deref().unwrap_or("");
                let res = handoff::complete_task(
                    &self.root,
                    id,
                    args.summary.as_deref().unwrap_or(""),
                    args.decision.as_deref(),
                )
                .map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&res).map_err(err_data)?)
                } else {
                    text_ok(format!(
                        "@atlas handoff completed id={} rev={}->{}\n",
                        res["task_id"].as_str().unwrap_or(id),
                        res["base_revision"].as_u64().unwrap_or(0),
                        res["completed_revision"].as_u64().unwrap_or(0),
                    ))
                }
            }
            _ => {
                let tasks = handoff::read_tasks(&self.root).map_err(err_data)?;
                let locks = handoff::read_locks(&self.root).unwrap_or_default();
                if json_out {
                    text_ok(
                        serde_json::to_string(&json!({"tasks": tasks, "locks": locks}))
                            .map_err(err_data)?,
                    )
                } else {
                    let mut out = format!(
                        "@atlas handoff tasks={} active_locks={}\n",
                        tasks.len(),
                        locks.len()
                    );
                    for t in &tasks {
                        out.push_str(&format!(
                            "- {} [{}|role={}|rev={}] {}\n",
                            t.id, t.status, t.role, t.base_revision, t.title
                        ));
                    }
                    text_ok(out)
                }
            }
        }
    }

    #[tool(description = "Incrementally scan changed files and update the local CodeAtlas index")]
    async fn atlas_refresh(
        &self,
        Parameters(args): Parameters<RefreshArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root.clone();
        let rebuild = args.rebuild.unwrap_or(false);
        let json_out = wants_json(args.format.as_deref());
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let mut worker =
            tokio::task::spawn_blocking(move || progress_refresh(&root, rebuild, &flag, false));
        tokio::select! {
            answer = &mut worker => {
                let change = answer
                    .map_err(anyhow::Error::from)
                    .and_then(|res| res)
                    .map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&change).map_err(err_data)?)
                } else {
                    text_ok(format!(
                        "@atlas refreshed rev={} parsed={} (+{} ~{} -{}) symbols={} edges={} embedded={} in {}ms\n",
                        change.revision,
                        change.parsed,
                        change.added,
                        change.modified,
                        change.removed,
                        change.symbols,
                        change.edges,
                        change.embedded_symbols,
                        change.duration_ms
                    ))
                }
            }
            _ = context.ct.cancelled() => {
                cancelled.store(true, Ordering::Relaxed);
                let _ = worker.await;
                Err(ErrorData::internal_error("Index refresh cancelled", None))
            }
        }
    }
}

#[tool_handler(
    name = "codeatlas",
    version = "0.2.1",
    instructions = "1. Call `atlas_context` directly on turn 1 with concise domain identifiers/nouns (exact args: `{ query: string, level?: \"L0\"|\"L1\"|\"L2\"|\"L3\", max_tokens?: number, session_id?: string, scope_paths?: string[] }` — skip schema inspection). 2. Batch `atlas_inspect({ target: \"<symbol or path:symbol>\", mode?: \"impact\"|\"flow\"|\"callers\"|\"callees\"|\"deps\"|\"tests\"|\"symbol\", depth?: 2, limit?: 25 })` and `atlas_search({ query: \"<term>\", mode?: \"all\"|\"symbol\"|\"semantic\", limit?: 15 })` in parallel. 3. Read ONLY cited `path:start-end` spans instead of broad grep sweeps. 4. Record fixes/decisions via `atlas_memory` or delegate via `atlas_handoff`."
)]
impl ServerHandler for Atlas {}
