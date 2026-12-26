use crate::{
    budget::ContextLevel, database, delta, exports, index, index_dir, memory, now, project_root,
    query, validate_index_dir,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileLock {
    pub path_pattern: String,
    pub task_id: String,
    pub owner_agent: String,
    pub acquired_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandoffTask {
    pub id: String,
    pub title: String,
    pub role: String,
    pub goal: String,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub scope_paths: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub status: String, // `pending` | `in_progress` | `completed`
    pub created_by: String,
    #[serde(default)]
    pub assigned_to: String,
    pub base_revision: u64,
    #[serde(default)]
    pub completed_revision: Option<u64>,
    pub created_at: u64,
    pub updated_at: u64,
    /// Pre-compiled compact context pack so the worker agent starts immediately in 1 call!
    pub compiled_context: String,
    #[serde(default)]
    pub boundary_contracts: Vec<String>,
    #[serde(default)]
    pub verification_tests: Vec<String>,
    #[serde(default)]
    pub outcome_summary: String,
}

fn tasks_path(root: &Path) -> PathBuf {
    index_dir(root).join("runtime").join("tasks.jsonl")
}

fn locks_path(root: &Path) -> PathBuf {
    index_dir(root).join("runtime").join("locks.json")
}

pub fn read_tasks(root: &Path) -> Result<Vec<HandoffTask>> {
    validate_index_dir(root)?;
    let path = tasks_path(root);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let mut map: BTreeMap<String, HandoffTask> = BTreeMap::new();
    let reader = BufReader::new(fs::File::open(path)?);
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(task) = serde_json::from_str::<HandoffTask>(trimmed) {
            map.insert(task.id.clone(), task);
        }
    }
    let mut out: Vec<HandoffTask> = map.into_values().collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn read_locks(root: &Path) -> Result<Vec<FileLock>> {
    validate_index_dir(root)?;
    let path = locks_path(root);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let bytes = fs::read(path)?;
    Ok(serde_json::from_slice(&bytes).unwrap_or_default())
}

fn save_locks(root: &Path, locks: &[FileLock]) -> Result<()> {
    exports::atomic_json(&locks_path(root), &locks)
}

pub struct CreateTaskInput {
    pub title: String,
    pub role: String,
    pub goal: String,
    pub constraints: Vec<String>,
    pub scope_paths: Vec<String>,
    pub depends_on: Vec<String>,
    pub created_by: String,
    pub max_tokens: usize,
}

pub fn create_task(root: &Path, input: CreateTaskInput) -> Result<HandoffTask> {
    let root = project_root(root)?;
    let db = database(&root)?;
    let latest = index::last_change(&db)?.context("Index is not ready")?;

    let mut tasks = read_tasks(&root)?;
    let next_idx = tasks.len() + 1;
    let id = format!("T-{next_idx:03}");

    // Build a targeted query combining title, goal, and scope paths
    let search_query = if input.scope_paths.is_empty() {
        format!("{} {}", input.title, input.goal)
    } else {
        format!(
            "{} {} {}",
            input.title,
            input.goal,
            input.scope_paths.join(" ")
        )
    };

    let pack = query::build_context_pack(
        &root,
        &search_query,
        ContextLevel::L2,
        input.max_tokens.clamp(400, 3_000),
        None,
        None,
        &input.scope_paths,
    )?;

    // Extract cross-layer boundary contracts (routes, API clients, exported interfaces)
    let mut contracts = BTreeSet::new();
    let mut tests = BTreeSet::new();
    for item in &pack.items {
        if matches!(
            item.node.kind.as_str(),
            "route" | "api_client" | "interface" | "trait" | "model" | "table"
        ) || item.node.metadata.contains_key("tauri_command")
        {
            let sig = item
                .node
                .metadata
                .get("signature")
                .map_or(item.node.name.as_str(), String::as_str);
            contracts.insert(format!(
                "{}:{} ({sig})",
                item.node.span.path, item.node.span.start_line
            ));
        }
        for rel in &item.relations {
            if rel.starts_with("~ test ") {
                tests.insert(rel.trim_start_matches("~ test ").to_string());
            }
        }
    }

    let compiled_context = crate::format::render_context_acf(&pack);
    let ts = now();
    let task = HandoffTask {
        id: id.clone(),
        title: input.title.trim().to_string(),
        role: if input.role.trim().is_empty() {
            "worker".into()
        } else {
            input.role.trim().to_string()
        },
        goal: input.goal.trim().to_string(),
        constraints: input.constraints,
        scope_paths: input.scope_paths,
        depends_on: input.depends_on,
        status: "pending".into(),
        created_by: if input.created_by.trim().is_empty() {
            "orchestrator".into()
        } else {
            input.created_by.trim().to_string()
        },
        assigned_to: String::new(),
        base_revision: latest.revision,
        completed_revision: None,
        created_at: ts,
        updated_at: ts,
        compiled_context,
        boundary_contracts: contracts.into_iter().take(12).collect(),
        verification_tests: tests.into_iter().take(10).collect(),
        outcome_summary: String::new(),
    };

    tasks.push(task.clone());
    exports::write_jsonl_public(&tasks_path(&root), &tasks)?;
    Ok(task)
}

pub fn claim_or_get_task(
    root: &Path,
    task_id: &str,
    agent: Option<&str>,
    claim: bool,
) -> Result<(HandoffTask, Option<delta::DeltaReport>, Vec<FileLock>)> {
    let root = project_root(root)?;
    let mut tasks = read_tasks(&root)?;
    let clean_id = task_id.trim();
    let Some(pos) = tasks
        .iter()
        .position(|t| t.id.eq_ignore_ascii_case(clean_id))
    else {
        bail!("Handoff task {task_id:?} not found");
    };

    let mut locks = read_locks(&root)?;
    let mut conflicting_locks = Vec::new();
    let owner = agent.unwrap_or("worker").trim();

    if claim {
        // Check for conflicting active file locks held by OTHER tasks
        for scope in &tasks[pos].scope_paths {
            for existing in &locks {
                if existing.task_id != tasks[pos].id
                    && (existing.path_pattern == *scope
                        || existing.path_pattern.starts_with(scope)
                        || scope.starts_with(&existing.path_pattern))
                {
                    conflicting_locks.push(existing.clone());
                }
            }
        }
        tasks[pos].status = "in_progress".into();
        tasks[pos].assigned_to = owner.to_string();
        tasks[pos].updated_at = now();
        exports::write_jsonl_public(&tasks_path(&root), &tasks)?;

        locks.retain(|l| l.task_id != tasks[pos].id);
        for scope in &tasks[pos].scope_paths {
            locks.push(FileLock {
                path_pattern: scope.clone(),
                task_id: tasks[pos].id.clone(),
                owner_agent: owner.to_string(),
                acquired_at: now(),
            });
        }
        save_locks(&root, &locks)?;
    }

    let task = tasks[pos].clone();
    // Automatically attach AST delta if upstream tasks advanced the revision since `base_revision`!
    let task_delta = delta::compute_delta(&root, Some(task.base_revision), agent)
        .ok()
        .filter(|d| !d.up_to_date);
    if let Some(sid) = agent.filter(|s| !s.trim().is_empty()) {
        let rev = task_delta
            .as_ref()
            .map_or(task.base_revision, |d| d.to_revision);
        let _ = delta::record_session_watermark(&root, sid, sid, rev, &[]);
    }

    Ok((task, task_delta, conflicting_locks))
}

pub fn complete_task(
    root: &Path,
    task_id: &str,
    summary: &str,
    record_decision: Option<&str>,
) -> Result<Value> {
    let root = project_root(root)?;
    if record_decision.is_some() {
        memory::mode::require_enabled(&root)?;
    }
    let mut tasks = read_tasks(&root)?;
    let clean_id = task_id.trim();
    let Some(pos) = tasks
        .iter()
        .position(|t| t.id.eq_ignore_ascii_case(clean_id))
    else {
        bail!("Handoff task {task_id:?} not found");
    };

    // Refresh index so any edits made by this worker agent are captured in a new revision!
    let change = crate::update(
        &root,
        index::IndexJob {
            cancelled: &std::sync::atomic::AtomicBool::new(false),
            rebuild: false,
            progress: &|_| {},
        },
    )?;

    tasks[pos].status = "completed".into();
    tasks[pos].completed_revision = Some(change.revision);
    tasks[pos].outcome_summary = summary.trim().to_string();
    tasks[pos].updated_at = now();
    let finished = tasks[pos].clone();
    exports::write_jsonl_public(&tasks_path(&root), &tasks)?;

    // Release file locks owned by this task
    let mut locks = read_locks(&root)?;
    locks.retain(|l| l.task_id != finished.id);
    save_locks(&root, &locks)?;

    // Persist non-trivial completion summary or architectural decision into Project Memory
    let mut warning = None;
    if !summary.trim().is_empty() {
        let mem_kind = if record_decision.is_some() {
            "decision"
        } else {
            "solved_bug"
        };
        let details = record_decision.unwrap_or("").to_string();
        warning = memory::record(
            &root,
            memory::RecordMemoryInput {
                kind: mem_kind.into(),
                title: format!("[{}] {}", finished.id, finished.title),
                summary: summary.trim().to_string(),
                details,
                anchors: finished.scope_paths.clone(),
                tags: vec![finished.role.clone(), "handoff".into()],
                agent: finished.assigned_to.clone(),
            },
        )
        .err()
        .map(|e| e.to_string());
    }

    let diff = delta::compute_delta(&root, Some(finished.base_revision), None).ok();
    Ok(json!({
        "task_id": finished.id,
        "memory_warning": warning,
        "status": "completed",
        "base_revision": finished.base_revision,
        "completed_revision": change.revision,
        "delta": diff,
    }))
}
