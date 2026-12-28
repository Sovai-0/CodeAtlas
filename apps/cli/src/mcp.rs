use crate::{explain, progress_refresh, symbol};
use anyhow::Result;
use atlas_core::{delta, format, handoff, memory, ContextLevel, ContextSession, Relation};
use rmcp::{
    handler::server::wrapper::Parameters,
    model::{
        CacheScope, Implementation, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
        ServerCapabilities, ServerConfig,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::stdio,
    ErrorData, RoleServer, ServerHandler, ServiceExt,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ContextArgs {
    /// Short 3-6 term task query, symbol, or path.
    query: String,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// Tier: "L0" (map), "L1" (targets), "L2" (default, graph+excerpt), "L3" (+slices), "L4" (full).
    level: Option<String>,
    /// Maximum BPE token budget.
    max_tokens: Option<usize>,
    /// Session key to deduplicate excerpts across turns.
    session_id: Option<String>,
    /// Base revision to include structural delta from.
    since_rev: Option<u64>,
    /// Relative path prefixes to restrict candidates.
    scope_paths: Option<Vec<String>>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct InspectArgs {
    /// Symbol name, node ID, route, or relative path.
    target: String,
    /// Destination symbol or file (required for mode="path").
    to: Option<String>,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// "impact" (default), "flow", "path", "symbol", "callers", "callees", "deps", "tests", or "module".
    mode: Option<String>,
    /// Maximum traversal hops.
    depth: Option<usize>,
    /// Maximum nodes or edges returned (1-80).
    limit: Option<usize>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SearchArgs {
    /// Identifier, phrase, or natural-language query.
    query: String,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// "all" (default hybrid), "symbol", or "semantic".
    mode: Option<String>,
    /// Maximum hits returned (1-40, default 12).
    limit: Option<usize>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DeltaArgs {
    /// Base index revision to diff against current index.
    since_rev: Option<u64>,
    /// Session ID whose last revision acts as baseline.
    session_id: Option<String>,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct MemoryArgs {
    /// "search", "list", "record", or "archive".
    action: String,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// Note kind for record: "decision" (default), "solved_bug", "known_issue", or "convention".
    kind: Option<String>,
    /// Search terms for action="search".
    query: Option<String>,
    /// Short note title for action="record".
    title: Option<String>,
    /// Concise takeaway for action="record".
    summary: Option<String>,
    /// Extended rationale for action="record".
    details: Option<String>,
    /// Related symbol names or relative file paths.
    anchors: Option<Vec<String>>,
    /// Topic labels for filtering notes.
    tags: Option<Vec<String>>,
    /// Note ID to archive for action="archive".
    id: Option<String>,
    /// Author or agent identifier.
    agent: Option<String>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HandoffArgs {
    /// "create", "claim", "get", "complete", or "list".
    action: String,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// Subtask ID for "claim", "get", or "complete".
    task_id: Option<String>,
    /// Subtask title for action="create".
    title: Option<String>,
    /// Worker role label for action="create" (default "worker").
    role: Option<String>,
    /// Subtask objective for action="create".
    goal: Option<String>,
    /// Invariants or guardrails for action="create".
    constraints: Option<Vec<String>>,
    /// Relative paths reserved by advisory lock.
    scope_paths: Option<Vec<String>>,
    /// Prerequisite subtask IDs for action="create".
    depends_on: Option<Vec<String>>,
    /// Agent identifier creating or claiming the task.
    agent: Option<String>,
    /// Completion summary for action="complete".
    summary: Option<String>,
    /// Architectural decision recorded on "complete".
    decision: Option<String>,
    /// Context BPE budget attached on "create" (default 1000).
    max_tokens: Option<usize>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RefreshArgs {
    /// Full re-index from source when true (default false).
    rebuild: Option<bool>,
    /// Target repo name or path (multi-repo only).
    project: Option<String>,
    /// "acf" (default compact text) or "json".
    format: Option<String>,
}

/// MCP server state. The workspace is resolved lazily so one global config entry
/// (`codeatlas serve` without `--project`) serves both single repositories and
/// multi-repository umbrella workspaces:
/// `project` tool argument > previously selected workspace > explicit `--project`
/// or index found from the working directory > indexed child repositories > client MCP roots.
#[derive(Clone)]
struct Atlas {
    cwd: Option<PathBuf>,
    explicit: Option<PathBuf>,
    startup: Option<PathBuf>,
    cached: Arc<Mutex<Option<PathBuf>>>,
    context_sessions: Arc<Mutex<BTreeMap<PathBuf, ContextSession>>>,
}

pub async fn serve(explicit: Option<PathBuf>) -> Result<()> {
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|dir| atlas_core::project_root(&dir).ok().or(Some(dir)));
    let startup = if explicit.is_some() {
        None
    } else {
        cwd.as_deref().and_then(find_index_root)
    };
    let initial_children = if explicit.is_none() && startup.is_none() {
        cwd.as_deref()
            .map(discover_child_indexes)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let project_label = explicit
        .as_deref()
        .or(startup.as_deref())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            if initial_children.is_empty() {
                "<auto: none indexed>".into()
            } else {
                format!("<auto: {} child indexes>", initial_children.len())
            }
        });
    eprintln!(
        "codeatlas serve {}: cwd={} project={}",
        env!("CARGO_PKG_VERSION"),
        cwd.as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        project_label,
    );
    Atlas {
        cwd,
        explicit,
        startup,
        cached: Arc::new(Mutex::new(None)),
        context_sessions: Arc::default(),
    }
    .serve(stdio())
    .await?
    .waiting()
    .await?;
    Ok(())
}

/// Walks up from `start` to the nearest directory that already has a CodeAtlas index,
/// stopping at `.git` boundaries so an unindexed repo never inherits a parent's index.
fn find_index_root(start: &Path) -> Option<PathBuf> {
    let start = atlas_core::project_root(start).ok()?;
    for dir in start.ancestors() {
        if atlas_core::has_index(dir) {
            return Some(dir.to_path_buf());
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    None
}

const MAX_DISCOVERY_DEPTH: usize = 3;
const MAX_DISCOVERY_VISITED: usize = 256;
const MAX_DISCOVERED_REPOS: usize = 32;

fn is_home_or_drive_root(dir: &Path) -> bool {
    if dir.parent().is_none() {
        return true;
    }
    for var in ["USERPROFILE", "HOME"] {
        if let Some(val) = std::env::var_os(var) {
            if let Ok(home) = atlas_core::project_root(Path::new(&val)) {
                if home == dir {
                    return true;
                }
            }
        }
    }
    false
}

fn skip_discovery_dir(name: &str) -> bool {
    if name.starts_with('.') || name.starts_with('$') {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "node_modules"
            | "target"
            | "dist"
            | "build"
            | "out"
            | "vendor"
            | "venv"
            | "env"
            | "__pycache__"
            | "bin"
            | "obj"
            | "coverage"
            | "tmp"
            | "temp"
            | "appdata"
            | "onedrive"
            | "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "system volume information"
    )
}

/// Breadth-first scan up to `MAX_DISCOVERY_DEPTH` levels below `base` to auto-detect
/// indexed child repositories inside an umbrella workspace (e.g. `workspace/repos/*`).
pub(super) fn discover_child_indexes(base: &Path) -> Vec<PathBuf> {
    let Ok(base) = atlas_core::project_root(base) else {
        return Vec::new();
    };
    if is_home_or_drive_root(&base) || atlas_core::has_index(&base) {
        return Vec::new();
    }

    let mut queue = VecDeque::new();
    queue.push_back((base, 0usize));
    let mut visited = 0usize;
    let mut found = Vec::new();

    while let Some((dir, depth)) = queue.pop_front() {
        if depth >= MAX_DISCOVERY_DEPTH
            || visited >= MAX_DISCOVERY_VISITED
            || found.len() >= MAX_DISCOVERED_REPOS
        {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_type()
                    .is_ok_and(|ft| ft.is_dir() && !ft.is_symlink())
            })
            .filter_map(|entry| {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                (!skip_discovery_dir(&name_str)).then(|| entry.path())
            })
            .collect();
        children.sort();

        for child in children {
            visited += 1;
            if atlas_core::has_index(&child) {
                let clean = atlas_core::project_root(&child).unwrap_or(child);
                found.push(clean);
                if found.len() >= MAX_DISCOVERED_REPOS {
                    break;
                }
            } else if depth + 1 < MAX_DISCOVERY_DEPTH && visited < MAX_DISCOVERY_VISITED {
                queue.push_back((child, depth + 1));
            }
            if visited >= MAX_DISCOVERY_VISITED {
                break;
            }
        }
    }

    found.sort();
    found.dedup();
    found
}

fn relative_repo_label(base: Option<&Path>, repo: &Path) -> Option<String> {
    let rel = repo.strip_prefix(base?).ok()?;
    let norm = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    (!norm.is_empty()).then_some(norm)
}

fn format_repo_choices(base: Option<&Path>, repos: &[PathBuf]) -> String {
    repos
        .iter()
        .map(|repo| {
            let name = atlas_core::project_name(repo);
            match relative_repo_label(base, repo) {
                Some(rel) if rel != name => format!("{name} ({rel})"),
                Some(rel) => rel,
                None => format!("{name} ({})", repo.display()),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let mut path = String::from_utf8(out).ok()?;
    if cfg!(windows) && path.len() >= 3 && path.starts_with('/') && path.as_bytes()[2] == b':' {
        path.remove(0);
    }
    Some(PathBuf::from(path))
}

const NOT_INDEXED: &str = "CodeAtlas: this workspace is not indexed. Use other tools here, or pass an indexed workspace's absolute path as `project`.";

impl Atlas {
    fn fixed_root(&self) -> Option<PathBuf> {
        self.explicit.clone().or_else(|| self.startup.clone())
    }

    fn selected_root(&self) -> Option<PathBuf> {
        self.fixed_root()
            .or_else(|| self.cached.lock().unwrap().clone())
    }

    fn discovered_roots(&self) -> Vec<PathBuf> {
        if self.explicit.is_some() || self.startup.is_some() {
            return Vec::new();
        }
        self.cwd
            .as_deref()
            .map(discover_child_indexes)
            .unwrap_or_default()
    }

    fn has_any_indexed_workspace(&self) -> bool {
        self.selected_root()
            .is_some_and(|root| atlas_core::has_index(&root))
            || !self.discovered_roots().is_empty()
    }

    fn match_named_repo(
        &self,
        needle: &str,
        candidates: &[PathBuf],
    ) -> std::result::Result<Option<PathBuf>, ErrorData> {
        if candidates.is_empty() {
            return Ok(None);
        }
        let exact: Vec<PathBuf> = candidates
            .iter()
            .filter(|repo| {
                atlas_core::project_name(repo) == needle
                    || relative_repo_label(self.cwd.as_deref(), repo)
                        .is_some_and(|rel| rel == needle)
            })
            .cloned()
            .collect();
        let matches = if !exact.is_empty() {
            exact
        } else {
            let lower = needle.to_ascii_lowercase();
            candidates
                .iter()
                .filter(|repo| {
                    atlas_core::project_name(repo).to_ascii_lowercase() == lower
                        || relative_repo_label(self.cwd.as_deref(), repo)
                            .is_some_and(|rel| rel.to_ascii_lowercase() == lower)
                })
                .cloned()
                .collect()
        };
        if matches.len() == 1 {
            return Ok(Some(matches[0].clone()));
        }
        if matches.len() > 1 {
            return Err(ErrorData::invalid_params(
                format!(
                    "CodeAtlas: ambiguous `project` '{needle}'. Pass a more specific path: {}",
                    format_repo_choices(self.cwd.as_deref(), &matches)
                ),
                None,
            ));
        }
        Ok(None)
    }

    fn resolve_project_arg(
        &self,
        arg: &str,
        discovered: &[PathBuf],
        client_roots: &[PathBuf],
        registered: &[PathBuf],
    ) -> std::result::Result<PathBuf, ErrorData> {
        let arg_path = Path::new(arg);
        if arg_path.is_absolute() {
            if let Some(found) = find_index_root(arg_path) {
                return Ok(found);
            }
        } else if let Some(cwd) = self.cwd.as_deref() {
            let joined = cwd.join(arg_path);
            if joined.exists() {
                if let Some(found) = find_index_root(&joined) {
                    return Ok(found);
                }
            }
        }

        let needle = arg.replace('\\', "/");
        let needle = needle.trim_matches('/').trim_start_matches("./");

        for pool in [discovered, client_roots, registered] {
            if let Some(found) = self.match_named_repo(needle, pool)? {
                return Ok(found);
            }
        }

        if let Some(found) = find_index_root(arg_path) {
            return Ok(found);
        }

        let available = if !discovered.is_empty() {
            discovered
        } else if !client_roots.is_empty() {
            client_roots
        } else {
            registered
        };
        if !available.is_empty() {
            return Err(ErrorData::invalid_params(
                format!(
                    "CodeAtlas: '{arg}' is not indexed. Available indexed repositories: {}",
                    format_repo_choices(self.cwd.as_deref(), available)
                ),
                None,
            ));
        }
        Err(ErrorData::invalid_params(NOT_INDEXED, None))
    }

    #[allow(deprecated)] // MCP roots remain supported across IDE clients (Cursor, Antigravity, Windsurf, VS Code).
    async fn client_root_indexes(&self, context: &RequestContext<RoleServer>) -> Vec<PathBuf> {
        let supports_roots = context
            .client_capabilities()
            .is_some_and(|capabilities| capabilities.roots.is_some());
        if !supports_roots {
            return Vec::new();
        }
        let Ok(Ok(listed)) =
            tokio::time::timeout(Duration::from_secs(2), context.peer.list_roots()).await
        else {
            return Vec::new();
        };
        let mut root_indexes: Vec<PathBuf> = listed
            .roots
            .iter()
            .filter_map(|root| file_uri_to_path(&root.uri))
            .flat_map(|path| {
                find_index_root(&path)
                    .map(|p| vec![p])
                    .unwrap_or_else(|| discover_child_indexes(&path))
            })
            .collect();
        root_indexes.sort();
        root_indexes.dedup();
        root_indexes
    }

    async fn root(
        &self,
        project: Option<&str>,
        context: &RequestContext<RoleServer>,
    ) -> std::result::Result<PathBuf, ErrorData> {
        let root = self.resolve_root(project, context).await?;
        if let Some(selected) = context.extensions.get::<SelectedProject>() {
            let _ = selected.0.set(root.clone());
        }
        Ok(root)
    }

    async fn resolve_root(
        &self,
        project: Option<&str>,
        context: &RequestContext<RoleServer>,
    ) -> std::result::Result<PathBuf, ErrorData> {
        let discovered = self.discovered_roots();
        if let Some(arg) = project.map(str::trim).filter(|p| !p.is_empty()) {
            let client_roots = if discovered.is_empty() && self.fixed_root().is_none() {
                self.client_root_indexes(context).await
            } else {
                Vec::new()
            };
            let registered = atlas_core::setup::registered_indexed_projects();
            let found = self.resolve_project_arg(arg, &discovered, &client_roots, &registered)?;
            if discovered.is_empty() && client_roots.len() <= 1 && self.fixed_root().is_none() {
                *self.cached.lock().unwrap() = Some(found.clone());
            }
            return Ok(found);
        }
        if let Some(root) = self.fixed_root() {
            if atlas_core::has_index(&root) {
                return Ok(root);
            }
            self.context_sessions.lock().unwrap().remove(&root);
            return Err(ErrorData::invalid_params(NOT_INDEXED, None));
        }
        if !discovered.is_empty() {
            return Err(ErrorData::invalid_params(
                format!(
                    "CodeAtlas: pass `project` to select which indexed repository to query. Available in this workspace: {}",
                    format_repo_choices(self.cwd.as_deref(), &discovered)
                ),
                None,
            ));
        }
        // Query dynamic MCP client roots on every call when no fixed startup repo exists so
        // switching folders in an IDE never stays stuck on a previous workspace.
        let root_indexes = self.client_root_indexes(context).await;
        if root_indexes.len() == 1 {
            return Ok(root_indexes[0].clone());
        }
        if root_indexes.len() > 1 {
            return Err(ErrorData::invalid_params(
                format!(
                    "CodeAtlas: pass `project` to select which indexed repository to query. Available in this workspace: {}",
                    format_repo_choices(self.cwd.as_deref(), &root_indexes)
                ),
                None,
            ));
        }
        let cached = self.cached.lock().unwrap().clone();
        if let Some(root) = cached {
            if atlas_core::has_index(&root) {
                return Ok(root);
            }
            self.context_sessions.lock().unwrap().remove(&root);
            return Err(ErrorData::invalid_params(NOT_INDEXED, None));
        }
        let registered = atlas_core::setup::registered_indexed_projects();
        if !registered.is_empty() {
            let names = registered
                .iter()
                .take(12)
                .map(|p| atlas_core::project_name(p))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ErrorData::invalid_params(
                format!(
                    "{NOT_INDEXED} Registered indexed repositories (pass `project` by name or path): {names}."
                ),
                None,
            ));
        }
        Err(ErrorData::invalid_params(NOT_INDEXED, None))
    }

    fn instructions(&self) -> String {
        match self.explicit.as_deref().or(self.startup.as_deref()) {
            Some(root) if atlas_core::has_index(root) => format!(
                "Indexed workspace: {}. Start with `atlas_context` using a short 3-6 term query (avoid 10+ keyword dumps). Check `[excerpt]`, `[chain]`, and `[proof]` first; do not re-read lines already shown in `[excerpt]`, only read remaining `[read]` windows you still need, then answer or edit when covered. Use one focused `atlas_inspect` for a missing link on a known target or one `atlas_search` for a missing target. Skip `atlas_memory` recording on routine lookups and localized fixes. After `git merge` or branch switches, re-query `atlas_context` (`atlas_refresh` if `stale=1`). Omit `project` here.",
                root.display()
            ),
            Some(_) => "CodeAtlas: this workspace is not indexed. Do not call CodeAtlas tools here.".into(),
            None => {
                let discovered = self.discovered_roots();
                if !discovered.is_empty() {
                    let parent = self
                        .cwd
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "<cwd>".into());
                    let example = atlas_core::project_name(&discovered[0]);
                    let repos = format_repo_choices(self.cwd.as_deref(), &discovered);
                    return format!(
                        "Multi-repository workspace ({parent}) with {} indexed child {}: {repos}. Pass `project` (e.g. \"{example}\") on every CodeAtlas call. Start with `atlas_context` using a short 3-6 term query and `project`, check `[excerpt]`, `[chain]`, and `[proof]` first without re-reading lines already in `[excerpt]`, read only remaining `[read]` windows under that repo, and answer or edit when covered. Use one focused `atlas_inspect` for a missing link on a known target or one `atlas_search` for a missing target. Skip `atlas_memory` recording on localized fixes. After `git merge` or branch switches, re-query `atlas_context` (`atlas_refresh` if `stale=1`).",
                        discovered.len(),
                        if discovered.len() == 1 { "repository" } else { "repositories" },
                    );
                }
                "CodeAtlas: no index found in the server's working directory. Do not call CodeAtlas tools unless they are available and your workspace's AGENTS.md or CLAUDE.md declares CodeAtlas. In that case, pass the absolute workspace root as `project` on the first call.".into()
            }
        }
    }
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
        description = "Build a token-budgeted code context pack (L0-L4), returning @atlas ACF text (or JSON) with [excerpt], [read] spans, [chain], [proof], [focus], memory, and delta. Call first on turn 1; use atlas_inspect for specific graph edges or atlas_search for raw hit lists.",
        annotations(
            title = "Build Context Pack",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn atlas_context(
        &self,
        Parameters(args): Parameters<ContextArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
        let level = ContextLevel::parse(args.level.as_deref());
        let budget = args.max_tokens.unwrap_or_else(|| level.default_budget());
        let scopes = args.scope_paths.unwrap_or_default();
        let pack = if let Some(id) = args
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            atlas_core::build_context_pack(
                &root,
                &args.query,
                level,
                budget,
                Some(id),
                args.since_rev,
                &scopes,
            )
        } else {
            self.context_sessions
                .lock()
                .unwrap()
                .entry(root.clone())
                .or_default()
                .build_context_pack(&root, &args.query, level, budget, args.since_rev, &scopes)
        }
        .map_err(err_data)?;

        if wants_json(args.format.as_deref()) {
            let s = serde_json::to_string(&pack).map_err(err_data)?;
            text_ok(s)
        } else {
            text_ok(format::render_context_acf(&pack))
        }
    }

    #[tool(
        description = "Query the AST graph or symbol source for target, returning @atlas ACF text (or JSON) for impact, flow, shortest path (requires to), symbol, callers, callees, deps, tests, or module. Use after atlas_context to trace exact edges; prefer atlas_context for initial discovery.",
        annotations(
            title = "Inspect Code Graph",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn atlas_inspect(
        &self,
        Parameters(args): Parameters<InspectArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
        let mode = args
            .mode
            .as_deref()
            .unwrap_or(if args.to.is_some() { "path" } else { "impact" })
            .trim()
            .to_ascii_lowercase();
        let json_out = wants_json(args.format.as_deref());

        if mode == "path" || args.to.is_some() {
            let dest = args
                .to
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ErrorData::invalid_params(
                        "mode='path' requires destination parameter `to`",
                        None,
                    )
                })?;
            let (rev, path_opt) =
                atlas_core::inspect_path(&root, &args.target, dest, args.depth.unwrap_or(6))
                    .map_err(err_data)?;
            if json_out {
                return text_ok(
                    serde_json::to_string(&json!({"revision": rev, "path": path_opt}))
                        .map_err(err_data)?,
                );
            }
            return text_ok(format::render_path_acf(
                rev,
                &args.target,
                dest,
                path_opt.as_ref(),
            ));
        }

        match mode.as_str() {
            "symbol" | "def" => {
                let data = symbol(&root, &args.target).map_err(err_data)?;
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
                let data = explain(&root, &args.target).map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&data).map_err(err_data)?)
                } else {
                    let graph: atlas_contract::Graph =
                        serde_json::from_value(data["relationships"].clone()).map_err(err_data)?;
                    let rev = atlas_core::changes(&root, 1)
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
                    &root,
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
                    &root,
                    &args.target,
                    rel,
                    args.depth.unwrap_or(default_depth),
                    args.limit.unwrap_or(28).min(80),
                )
                .map_err(err_data)?;
                let rev = atlas_core::changes(&root, 1)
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
        description = "Search symbols, AST FTS5 tokens, and local multilingual embeddings via RRF, returning ranked file:line hits as @atlas ACF text (or JSON). Use for direct symbol or concept lookup when a full atlas_context pack is unnecessary.",
        annotations(
            title = "Hybrid Code Search",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn atlas_search(
        &self,
        Parameters(args): Parameters<SearchArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
        let limit = args.limit.unwrap_or(12).clamp(1, 40);
        let mode = args.mode.as_deref().unwrap_or("all");
        let hits =
            atlas_core::search_filtered(&root, &args.query, mode, limit).map_err(err_data)?;
        let rev = atlas_core::changes(&root, 1)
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
        description = "Compute structural AST symbol, signature, dependency, and test diffs since since_rev or session_id as @atlas ACF text (or JSON). Use after edits, atlas_refresh, or branch switches instead of re-fetching atlas_context.",
        annotations(
            title = "Compute Structural Delta",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn atlas_delta(
        &self,
        Parameters(args): Parameters<DeltaArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
        let report = delta::compute_delta(&root, args.since_rev, args.session_id.as_deref())
            .map_err(err_data)?;
        if wants_json(args.format.as_deref()) {
            text_ok(serde_json::to_string(&report).map_err(err_data)?)
        } else {
            text_ok(format::render_delta_acf(&report))
        }
    }

    #[tool(
        description = "Search, list, record, or archive persistent workspace notes (.codeatlas), returning @atlas ACF text (or JSON). search/list are read-only; record appends a note and archive marks id archived. Record only non-obvious architectural decisions; atlas_context surfaces matching notes automatically.",
        annotations(
            title = "Manage Project Memory",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn atlas_memory(
        &self,
        Parameters(args): Parameters<MemoryArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
        let action = args.action.trim().to_ascii_lowercase();
        let json_out = wants_json(args.format.as_deref());
        match action.as_str() {
            "record" | "add" => {
                let recorded = memory::record(
                    &root,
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
                    let mut summary = format!("@atlas memory recorded id={id}\n");
                    if let Some(warning) = recorded["warning"].as_str() {
                        summary.push_str(warning);
                    }
                    text_ok(summary)
                }
            }
            "archive" | "resolve" => {
                let id = args.id.as_deref().unwrap_or("");
                let updated = memory::update_status(&root, id, "archived").map_err(err_data)?;
                text_ok(format!("@atlas memory archived id={}\n", updated.id))
            }
            "search" => {
                let q = args.query.unwrap_or_default();
                let anchors = args.anchors.unwrap_or_default();
                let hits =
                    memory::search_memory(&root, None, &q, &anchors, 10).map_err(err_data)?;
                let conv = memory::read_conventions(&root).ok();
                if json_out {
                    text_ok(serde_json::to_string(&hits).map_err(err_data)?)
                } else {
                    text_ok(format::render_memory_acf(&hits, &[], conv.as_ref()))
                }
            }
            _ => {
                let entries = memory::read_all_entries(&root).map_err(err_data)?;
                let conv = memory::read_conventions(&root).ok();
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
        description = "Manage multi-agent subtasks and advisory path locks (.codeatlas), returning @atlas ACF text (or JSON). Actions: create (new task), claim (lock scope_paths), get (read task and lock conflicts), complete (release locks with summary/decision), list (all tasks/locks). Use atlas_memory for standalone notes.",
        annotations(
            title = "Coordinate Subtask Handoffs",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn atlas_handoff(
        &self,
        Parameters(args): Parameters<HandoffArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
        let action = args.action.trim().to_ascii_lowercase();
        let json_out = wants_json(args.format.as_deref());
        match action.as_str() {
            "create" => {
                let task = handoff::create_task(
                    &root,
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
                let (task, task_delta, conflicts) =
                    handoff::claim_or_get_task(&root, id, args.agent.as_deref(), action == "claim")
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
                    &root,
                    id,
                    args.summary.as_deref().unwrap_or(""),
                    args.decision.as_deref(),
                )
                .map_err(err_data)?;
                if json_out {
                    text_ok(serde_json::to_string(&res).map_err(err_data)?)
                } else {
                    text_ok(format!(
                        "@atlas handoff completed id={} rev={}->{}\n{}",
                        res["task_id"].as_str().unwrap_or(id),
                        res["base_revision"].as_u64().unwrap_or(0),
                        res["completed_revision"].as_u64().unwrap_or(0),
                        res["memory_warning"].as_str().unwrap_or(""),
                    ))
                }
            }
            _ => {
                let tasks = handoff::read_tasks(&root).map_err(err_data)?;
                let locks = handoff::read_locks(&root).unwrap_or_default();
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

    #[tool(
        description = "Incrementally rescan changed files and update .codeatlas/index.db, returning revision and file counts as @atlas ACF text (or JSON). Pass rebuild=true for full re-index; requires an existing index. Call after edits or branch switches before atlas_delta or atlas_inspect.",
        annotations(
            title = "Refresh Code Index",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn atlas_refresh(
        &self,
        Parameters(args): Parameters<RefreshArgs>,
        context: RequestContext<RoleServer>,
    ) -> ToolResult {
        let root = self.root(args.project.as_deref(), &context).await?;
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
                    let mut summary = format!(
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
                    );
                    if change.warnings.iter().any(|w| w.starts_with("Git exclusion failed:")) {
                        summary.push_str("Warning: local data may be staged. Check git status and add /.codeatlas/ to the project .gitignore. See JSON for the cause.\n");
                    }
                    text_ok(summary)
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

// Scope the resolved project to one request, including concurrent calls on different roots.
#[derive(Clone, Default)]
struct SelectedProject(Arc<std::sync::OnceLock<PathBuf>>);

fn diagnostic() -> bool {
    std::env::var_os("CODEATLAS_DIAGNOSTIC").is_some_and(|s| s == "1")
}

#[tool_handler]
impl ServerHandler for Atlas {
    async fn initialize(
        &self,
        request: rmcp::model::InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::InitializeResult, ErrorData> {
        let start = Instant::now();
        context.peer.set_peer_info(request.clone());
        let result = self.negotiate_initialize(&request);
        if !diagnostic() {
            atlas_core::activity::record(
                "initialize",
                Some(&request.client_info.name),
                self.fixed_root().as_deref(),
                start,
                result.is_err().then_some("protocol"),
            );
        }
        result
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        mut context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        use rmcp::model::CallToolResponse;
        let start = Instant::now();
        let operation = match request.name.as_ref() {
            "atlas_context" => "atlas_context",
            "atlas_inspect" => "atlas_inspect",
            "atlas_search" => "atlas_search",
            "atlas_delta" => "atlas_delta",
            "atlas_memory" => "atlas_memory",
            "atlas_handoff" => "atlas_handoff",
            "atlas_refresh" => "atlas_refresh",
            _ => "unknown_tool",
        };
        let client = context.client_info().map(|c| c.name);
        let selected = SelectedProject::default();
        context.extensions.insert(selected.clone());
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let result = Self::tool_router().call(call).await;
        let error = match &result {
            Err(e) => Some(match e.code.0 {
                -32602 => "invalid_params",
                -32601 => "unknown_tool",
                _ => "internal_error",
            }),
            Ok(CallToolResponse::Complete(r)) if r.is_error == Some(true) => Some("tool_error"),
            _ => None,
        };
        atlas_core::activity::record(
            operation,
            client.as_deref(),
            selected.0.get().map(PathBuf::as_path),
            start,
            error,
        );
        result
    }
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("codeatlas", env!("CARGO_PKG_VERSION")))
            .with_instructions(self.instructions())
    }

    #[allow(deprecated)] // Keep tool discovery available to clients that supply MCP roots.
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let start = Instant::now();
        // Codex starts stdio servers in the chat's working directory. Other clients
        // may need the tools to select an indexed workspace with `project`.
        let codex_without_roots = context
            .client_info()
            .is_some_and(|client| client.name == "codex-mcp-client")
            && context
                .client_capabilities()
                .is_none_or(|capabilities| capabilities.roots.is_none());
        let tools = if codex_without_roots && !self.has_any_indexed_workspace() {
            Vec::new()
        } else {
            Self::tool_router().list_all()
        };
        let mut result = ListToolsResult::with_all_items(tools);
        if context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28)
        {
            result.ttl_ms = Some(0);
            result.cache_scope = Some(CacheScope::Public);
        }
        if !diagnostic() {
            atlas_core::activity::record(
                "tools/list",
                context.client_info().as_ref().map(|c| c.name.as_str()),
                self.fixed_root().as_deref(),
                start,
                None,
            );
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "codeatlas-mcp-{tag}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(atlas_core::project_root(&path).unwrap_or(path))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mark_indexed(dir: &Path) {
        let index_dir = dir.join(".codeatlas");
        fs::create_dir_all(&index_dir).unwrap();
        fs::write(index_dir.join("index.db"), b"sqlite").unwrap();
    }

    #[test]
    fn discovers_nested_child_repositories_and_resolves_short_names() {
        let umbrella = TempDir::new("umbrella");
        fs::create_dir_all(umbrella.0.join(".git")).unwrap();
        fs::create_dir_all(umbrella.0.join("docs/billing-service")).unwrap();
        fs::create_dir_all(umbrella.0.join("node_modules/ignored-pkg")).unwrap();
        mark_indexed(&umbrella.0.join("node_modules/ignored-pkg"));

        let repo_a = umbrella.0.join("repos/auth-service");
        let repo_b = umbrella.0.join("repos/billing-service");
        let unindexed = umbrella.0.join("repos/unindexed-service");
        fs::create_dir_all(&repo_a).unwrap();
        fs::create_dir_all(&repo_b).unwrap();
        fs::create_dir_all(&unindexed).unwrap();
        mark_indexed(&repo_a);
        mark_indexed(&repo_b);

        assert!(find_index_root(&umbrella.0).is_none());
        let discovered = discover_child_indexes(&umbrella.0);
        let expected_a = atlas_core::project_root(&repo_a).unwrap();
        let expected_b = atlas_core::project_root(&repo_b).unwrap();
        assert_eq!(discovered, vec![expected_a.clone(), expected_b.clone()]);

        let atlas = Atlas {
            cwd: Some(umbrella.0.clone()),
            explicit: None,
            startup: None,
            cached: Arc::new(Mutex::new(None)),
            context_sessions: Arc::default(),
        };
        assert!(atlas.has_any_indexed_workspace());
        let instructions = atlas.instructions();
        assert!(instructions.contains("auth-service (repos/auth-service)"));
        assert!(instructions.contains("billing-service (repos/billing-service)"));

        assert_eq!(
            atlas
                .resolve_project_arg("billing-service", &discovered, &[], &[])
                .unwrap(),
            expected_b
        );
        assert_eq!(
            atlas
                .resolve_project_arg("repos/auth-service", &discovered, &[], &[])
                .unwrap(),
            expected_a
        );
        assert!(atlas
            .resolve_project_arg("unindexed-service", &discovered, &[], &[])
            .is_err());

        // Registered Desktop/CLI projects also resolve by short name when outside `<cwd>`
        let external = TempDir::new("registered-ext");
        let ext_repo = external.0.join("payments-core");
        fs::create_dir_all(&ext_repo).unwrap();
        mark_indexed(&ext_repo);
        let ext_clean = atlas_core::project_root(&ext_repo).unwrap();
        assert_eq!(
            atlas
                .resolve_project_arg("payments-core", &[], &[], &[ext_clean.clone()])
                .unwrap(),
            ext_clean
        );
    }

    #[test]
    fn rejects_ambiguous_short_name_when_two_subtrees_share_folder_name() {
        let umbrella = TempDir::new("ambiguous");
        let a = umbrella.0.join("team-a/api");
        let b = umbrella.0.join("team-b/api");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        mark_indexed(&a);
        mark_indexed(&b);

        let discovered = discover_child_indexes(&umbrella.0);
        let atlas = Atlas {
            cwd: Some(umbrella.0.clone()),
            explicit: None,
            startup: None,
            cached: Arc::new(Mutex::new(None)),
            context_sessions: Arc::default(),
        };
        let err = atlas
            .resolve_project_arg("api", &discovered, &[], &[])
            .unwrap_err();
        assert!(err.message.contains("ambiguous"));
        assert_eq!(
            atlas
                .resolve_project_arg("team-b/api", &discovered, &[], &[])
                .unwrap(),
            atlas_core::project_root(&b).unwrap()
        );
    }
}
