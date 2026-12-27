use crate::{index_dir, is_reparse_point, project_name, project_root, query, Change};
use anyhow::{bail, Context, Result};
use atlas_contract::{GRAPH_KINDS, SCHEMA_VERSION};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

pub const GUIDE: &str = "\
1. Call `atlas_context` first with a short focused query (3-6 terms or known symbol names; avoid dumping 10+ mixed keywords). Default level is `L2`. Pass `project` only when serving multiple repositories.\n\
2. Check `[excerpt]`, `[chain]`, and `[proof]` first; do not re-read lines already shown in `[excerpt]`. Read the relevant L2 `[read]` windows you still need to inspect or edit. Use one `atlas_inspect` (`flow`, `impact`, or `path` with `to`) for a missing link on known targets, or one `atlas_search` for a missing target.\n\
3. After `git merge`, `rebase`, or branch switches adding new modules, call `atlas_context` again for the merged area (run `atlas_refresh` first if `stale=1`).\n\
4. Call `atlas_memory({ action: \"record\", ... })` only for non-trivial architectural decisions or when the user asks to save a project note; skip it on routine lookups and localized bug fixes.";

pub const GLOBAL_GUIDE: &str = "\
When `codeatlas` MCP tools are available and the active workspace (or a child repository) is indexed:\n\
1. Call `atlas_context` first with a short focused query (3-6 terms or known symbol names; avoid dumping 10+ mixed keywords). Default level is `L2`. Pass `project` (repository name or path) when working across multiple repositories or when prompted. In unindexed folders where CodeAtlas tools are hidden or report not indexed, use standard search and file-reading tools directly.\n\
2. Check `[excerpt]`, `[chain]`, and `[proof]` first; do not re-read lines already shown in `[excerpt]`. Read the relevant L2 `[read]` windows you still need to inspect or edit. Use one `atlas_inspect` (`flow`, `impact`, or `path` with `to`) for a missing link on known targets, or one `atlas_search` for a missing target.\n\
3. After `git merge`, `rebase`, or branch switches adding new modules, call `atlas_context` again for the merged area (run `atlas_refresh` first if `stale=1`).\n\
4. Call `atlas_memory({ action: \"record\", ... })` only for non-trivial architectural decisions or when the user asks to save a project note; skip it on routine lookups and localized bug fixes.";

pub(crate) const GUIDE_V050: &str = "\
1. Call `atlas_context` first with a short focused query (3-6 terms or known symbol names; avoid dumping 10+ mixed keywords). The default level is `L2`. Pass `project` when the MCP server serves multiple repositories or has no workspace.\n\
2. Check `[chain]` and `[proof]` first, then Read the relevant L2 `[read]` windows you still need to inspect or edit. Stop navigating when those lines answer the task. Use one `atlas_inspect` (`flow`, `impact`, or `path` with `to`) for a missing link on known targets, or one `atlas_search` for a missing target.\n\
3. After `git merge`, `rebase`, or branch switches that bring in new modules, call `atlas_context` again for the merged area (run `atlas_refresh` first if the header shows `stale=1`).\n\
4. Record key bug fixes or architectural choices via `atlas_memory({ action: \"record\", kind: \"solved_bug\"|\"decision\", title, summary, anchors })` (or `atlas_handoff`).";

pub(crate) const GLOBAL_GUIDE_V050: &str = "\
When `codeatlas` MCP tools are available and the active workspace (or a child repository) is indexed:\n\
1. Call `atlas_context` first with a short focused query (3-6 terms or known symbol names; avoid dumping 10+ mixed keywords). The default level is `L2`. Pass `project` (repository name or path) when working across multiple repositories or when prompted. In unindexed folders where CodeAtlas tools are hidden or report not indexed, use standard search and file-reading tools directly.\n\
2. Check `[chain]` and `[proof]` first, then Read the relevant L2 `[read]` windows you still need to inspect or edit. Stop navigating when those lines answer the task. Use one `atlas_inspect` (`flow`, `impact`, or `path` with `to`) for a missing link on known targets, or one `atlas_search` for a missing target.\n\
3. After `git merge`, `rebase`, or branch switches that bring in new modules, call `atlas_context` again for the merged area (run `atlas_refresh` first if the header shows `stale=1`).\n\
4. Record key bug fixes or architectural choices via `atlas_memory({ action: \"record\", kind: \"solved_bug\"|\"decision\", title, summary, anchors })` (or `atlas_handoff`).";

pub(crate) const DOT_CODEATLAS_GITIGNORE: &str = "\
# Generated runtime files. Check memory visibility with codeatlas memory status.
index.db
index.db-wal
index.db-shm
index.db-journal
writer.lock
runtime/
metrics/
graphs/
context/
history/
";

pub(crate) fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    atomic(path, |writer| {
        serde_json::to_writer_pretty(&mut *writer, value)?;
        writeln!(writer)?;
        Ok(())
    })
}

fn atomic(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<&mut fs::File>) -> Result<()>,
) -> Result<()> {
    let parent = path.parent().context("Missing export directory")?;
    for ancestor in parent.ancestors() {
        match ancestor.symlink_metadata() {
            Ok(info) if info.is_symlink() || is_reparse_point(&info) => {
                bail!(
                    "Cannot write through linked directory {}",
                    ancestor.display()
                );
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(temp.as_file_mut());
        write(&mut writer)?;
        writer.flush()?;
    }
    temp.persist(path)
        .with_context(|| format!("Could not publish {}", path.display()))?;
    Ok(())
}

pub(crate) fn text_file(path: &Path, content: &str) -> Result<()> {
    atomic(path, |writer| {
        writer.write_all(content.as_bytes())?;
        Ok(())
    })
}

pub(crate) fn write_jsonl_public<T: Serialize>(path: &Path, rows: &[T]) -> Result<()> {
    jsonl_file(path, rows.iter())
}

fn jsonl_file<T: Serialize>(path: &Path, rows: impl IntoIterator<Item = T>) -> Result<()> {
    atomic(path, |writer| {
        for row in rows {
            serde_json::to_writer(&mut *writer, &row)?;
            writeln!(writer)?;
        }
        Ok(())
    })
}

pub(crate) fn published_revision(root: &Path) -> Option<u64> {
    let path = index_dir(root).join("manifest.json");
    crate::index::reject_link(&path).ok()?;
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|manifest| manifest["revision"].as_u64())
        .filter(|revision| *revision < i64::MAX as u64)
}

/// Fast, lightweight publish executed after index updates (< 5 ms): updates `.gitignore`,
/// compact L0 `PROJECT.md`, `ARCHITECTURE.md`, `AGENT_GUIDE.md`, `metrics/usage.json`, and `manifest.json`
/// without dumping megabytes of unused `.jsonl` files on every file save.
pub(crate) fn publish(root: &Path, db: &Connection, change: &Change) -> Result<()> {
    let dir = index_dir(root);
    let gitignore_path = dir.join(".gitignore");
    if !gitignore_path.exists() {
        text_file(&gitignore_path, DOT_CODEATLAS_GITIGNORE)?;
    }
    fs::create_dir_all(dir.join("memory"))?;
    fs::create_dir_all(dir.join("runtime"))?;

    let overview = query::overview_from(root, db)?;
    let latest_bytes = db.query_row("SELECT COALESCE(SUM(size), 0) FROM files", [], |row| {
        row.get::<_, u64>(0)
    })?;

    let mut project = format!(
        "# {}\n\nIndexed rev {}. {} files, {} symbols, {} edges.\n\n",
        project_name(root),
        overview.revision,
        overview.files,
        overview.symbols,
        overview.edges
    );
    project.push_str("## Stack\n\n");
    for (lang, count) in &overview.languages {
        project.push_str(&format!("- {lang}: {count}\n"));
    }
    project.push_str("\n## Modules\n\n");
    for module in overview.modules.iter().take(32) {
        project.push_str(&format!("- {module}\n"));
    }
    if overview.modules.len() > 32 {
        project.push_str(&format!(
            "- (+{} more modules via `atlas_context` L0)\n",
            overview.modules.len() - 32
        ));
    }

    let mut architecture =
        String::from("# Architecture\n\nModule dependencies and primary entry points.\n\n");
    {
        let mut stmt = db.prepare(
            "SELECT source, target, confidence, evidence_path, start_line FROM edges
             WHERE kind = 'module_dependency' ORDER BY source, target LIMIT 80",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u32>(4)?,
            ))
        })?;
        for row in rows {
            let (src, dst, conf, path, line) = row?;
            architecture.push_str(&format!(
                "- {} → {} ({conf}, {path}:{line})\n",
                src.trim_start_matches("module:"),
                dst.trim_start_matches("module:"),
            ));
        }
    }
    architecture.push_str("\n## Entry points & routes\n\n");
    {
        let mut stmt = db.prepare(
            "SELECT name, path, start_line FROM nodes
             WHERE kind IN ('route', 'api_route', 'entry_point') ORDER BY path, start_line LIMIT 80",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
            ))
        })?;
        for row in rows {
            let (name, path, line) = row?;
            architecture.push_str(&format!("- {name} — {path}:{line}\n"));
        }
    }

    text_file(&dir.join("PROJECT.md"), &project)?;
    text_file(&dir.join("ARCHITECTURE.md"), &architecture)?;
    text_file(
        &dir.join("AGENT_GUIDE.md"),
        &format!("# CodeAtlas Agent Guide\n\n{GUIDE}\n"),
    )?;
    atomic_json(
        &dir.join("metrics/usage.json"),
        &json!({
            "revision": change.revision,
            "latest": change,
            "indexed_source_bytes": latest_bytes,
            "estimated_full_source_tokens": latest_bytes.div_ceil(4),
            "semantic_enabled": crate::semantic::is_semantic_available(),
            "agent_actual_tokens": null
        }),
    )?;
    atomic_json(
        &dir.join("manifest.json"),
        &json!({
            "schema_version": SCHEMA_VERSION,
            "revision": change.revision,
            "indexed_at": change.indexed_at,
            "index": "index.db",
            "graphs": GRAPH_KINDS,
            "files": overview.files,
            "coverage": overview.coverage,
            "unresolved": overview.unresolved,
            "diagnostics": overview.diagnostics,
            "semantic_enabled": crate::semantic::is_semantic_available(),
        }),
    )
}

/// On-demand full JSONL export (`codeatlas export`) for external graph inspection pipelines.
pub fn export_jsonl(root: &Path) -> Result<Value> {
    let root = project_root(root)?;
    let db = crate::database(&root)?;
    let change = crate::index::last_change(&db)?.context("Index is not ready")?;
    let dir = index_dir(&root);
    let nodes = query::all_nodes(&db)?;
    let edges = query::all_edges(&db)?;
    let revisions = query::changes_from(&db, 10_000)?;

    for kind in GRAPH_KINDS {
        let selected = edges
            .iter()
            .filter(|edge| query::view_kinds(kind).contains(&edge.kind.as_str()))
            .collect::<Vec<_>>();
        let included = selected
            .iter()
            .flat_map(|edge| [edge.source.as_str(), edge.target.as_str()])
            .collect::<BTreeSet<_>>();
        let node_rows = nodes
            .iter()
            .filter(|node| {
                included.contains(node.id.as_str())
                    || (kind == "files" && node.kind == "file")
                    || (kind == "architecture" && node.kind == "module")
            })
            .map(|node| json!({"record": "node", "revision": change.revision, "node": node}));
        let edge_rows = selected
            .iter()
            .map(|edge| json!({"record": "edge", "revision": change.revision, "edge": edge}));
        jsonl_file(
            &dir.join("graphs").join(format!("{kind}.jsonl")),
            node_rows.chain(edge_rows),
        )?;
    }
    jsonl_file(
        &dir.join("context/modules/index.jsonl"),
        nodes.iter().filter(|node| node.kind == "module"),
    )?;
    jsonl_file(
        &dir.join("context/symbols/index.jsonl"),
        nodes
            .iter()
            .filter(|node| !matches!(node.kind.as_str(), "file" | "module")),
    )?;
    jsonl_file(&dir.join("history/changes.jsonl"), revisions.iter().rev())?;
    Ok(json!({
        "exported_revision": change.revision,
        "nodes": nodes.len(),
        "edges": edges.len(),
        "dir": dir.join("graphs").display().to_string(),
    }))
}

pub fn write_benchmark(root: &Path, report: &Value) -> Result<PathBuf> {
    let root = project_root(root)?;
    crate::validate_index_dir(&root)?;
    let path = index_dir(&root).join("metrics/benchmark.json");
    atomic_json(&path, report)?;
    Ok(path)
}

#[derive(Clone, Debug, Serialize)]
pub struct GuideInstall {
    pub target: String,
    pub path: String,
    pub updated: bool,
}

pub fn install_agent_guide(root: &Path, target: &str) -> Result<GuideInstall> {
    let root = project_root(root)?;
    let (label, file) = match target.to_ascii_lowercase().as_str() {
        "agents" | "agents.md" | "codex" | "opencode" => ("agents", "AGENTS.md"),
        "claude" | "claude.md" => ("claude", "CLAUDE.md"),
        "gemini" | "gemini.md" | "antigravity" => ("gemini", "GEMINI.md"),
        _ => bail!("Select AGENTS.md, CLAUDE.md, or GEMINI.md"),
    };
    let path = root.join(file);
    let updated = crate::setup::changes::execute(
        "project",
        label,
        Some(&root),
        &crate::setup::resolve_cli_binary(),
        false,
        false,
    )?
    .updated;
    Ok(GuideInstall {
        target: label.into(),
        path: path.display().to_string(),
        updated,
    })
}
