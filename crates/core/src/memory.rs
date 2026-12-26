use crate::{database, index, index_dir, now, project_root, semantic, validate_index_dir};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

pub mod backup;
pub mod mode;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnchorSnapshot {
    pub target: String,
    #[serde(default)]
    pub sig_hash: String,
    #[serde(default)]
    pub body_hash: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    /// `decision` | `solved_bug` | `known_issue` | `convention`
    pub kind: String,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub anchors: Vec<AnchorSnapshot>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub revision: u64,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub agent: String,
}

fn default_status() -> String {
    "active".into()
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryHit {
    pub entry: MemoryEntry,
    pub score: f64,
    pub stale_anchors: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Conventions {
    #[serde(default)]
    pub rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived_rules: Vec<(usize, String)>,
    #[serde(default)]
    pub architecture_boundaries: Vec<String>,
    #[serde(default)]
    pub preferred_patterns: BTreeMap<String, String>,
}

fn memory_dir(root: &Path) -> PathBuf {
    index_dir(root).join("memory")
}

fn file_for_kind(dir: &Path, kind: &str) -> Result<PathBuf> {
    match kind {
        "decision" | "decisions" => Ok(dir.join("decisions.jsonl")),
        "solved_bug" | "bug" | "solved_bugs" => Ok(dir.join("solved_bugs.jsonl")),
        "known_issue" | "issue" | "known_issues" => Ok(dir.join("known_issues.jsonl")),
        _ => bail!("Unknown memory kind {kind:?}. Expected decision, solved_bug, known_issue, or convention"),
    }
}

pub fn normalize_kind(kind: &str) -> Result<&'static str> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "decision" | "decisions" | "arch" => Ok("decision"),
        "solved_bug" | "bug" | "solved_bugs" | "fix" => Ok("solved_bug"),
        "known_issue" | "issue" | "known_issues" | "debt" => Ok("known_issue"),
        "convention" | "conventions" | "rule" => Ok("convention"),
        _ => bail!("Expected memory kind: decision, solved_bug, known_issue, or convention"),
    }
}

pub fn read_conventions(root: &Path) -> Result<Conventions> {
    mode::require_enabled(root)?;
    validate_index_dir(root)?;
    let path = memory_dir(root).join("conventions.json");
    if !path.is_file() {
        return Ok(Conventions::default());
    }
    let bytes = fs::read(&path).with_context(|| format!("Could not read {}", path.display()))?;
    let mut conventions: Conventions = serde_json::from_slice(&bytes).unwrap_or_default();
    conventions.archived_rules.clear();
    Ok(conventions)
}

pub fn add_convention(root: &Path, rule: &str) -> Result<Conventions> {
    let root = project_root(root)?;
    validate_index_dir(&root)?;
    crate::git::initialize(&root)?;
    let _guard = backup::lock(&root)?;
    mode::require_enabled(&root)?;
    let before = backup::Snapshot::local(&root)?;
    let mut next = before.clone();
    let conv = &mut next.conventions;
    let clean = rule.trim().to_string();
    if !clean.is_empty() && !conv.rules.iter().any(|r| r == &clean) {
        conv.rules.push(clean);
    }
    backup::commit_edit(&root, &before, &next)?;
    Ok(next.conventions)
}

pub fn read_all_entries(root: &Path) -> Result<Vec<MemoryEntry>> {
    mode::require_enabled(root)?;
    validate_index_dir(root)?;
    let dir = memory_dir(root);
    let mut map: BTreeMap<String, MemoryEntry> = BTreeMap::new();
    for file in ["decisions.jsonl", "solved_bugs.jsonl", "known_issues.jsonl"] {
        let path = dir.join(file);
        if !path.is_file() {
            continue;
        }
        let reader = BufReader::new(fs::File::open(&path)?);
        for line in reader.lines() {
            let line = line?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<MemoryEntry>(trimmed) {
                map.insert(entry.id.clone(), entry);
            }
        }
    }
    let mut list: Vec<MemoryEntry> = map
        .into_values()
        .filter(|e| e.status != "deleted")
        .collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
    Ok(list)
}

fn snapshot_anchors(db: Option<&Connection>, raw_anchors: &[String]) -> Vec<AnchorSnapshot> {
    let mut out = Vec::new();
    for target in raw_anchors {
        let trimmed = target.trim().replace('\\', "/");
        if trimmed.is_empty() {
            continue;
        }
        if let Some(conn) = db {
            let found: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT id, sig_hash, body_hash FROM nodes
                     WHERE id = ?1 OR name = ?1 COLLATE NOCASE OR path = ?1 COLLATE NOCASE
                     ORDER BY (id = ?1) DESC, (kind = 'file') ASC LIMIT 1",
                    [&trimmed],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
            if let Some((id, sig_hash, body_hash)) = found {
                out.push(AnchorSnapshot {
                    target: id,
                    sig_hash,
                    body_hash,
                });
                continue;
            }
        }
        out.push(AnchorSnapshot {
            target: trimmed,
            sig_hash: String::new(),
            body_hash: String::new(),
        });
    }
    out
}

/// Checks whether any symbol/file anchors referenced by a memory entry were deleted or changed
/// since the memory entry was recorded.
pub fn check_stale_anchors(db: &Connection, entry: &MemoryEntry) -> Vec<String> {
    let mut stale = Vec::new();
    for anchor in &entry.anchors {
        let row: Option<(String, String)> = db
            .query_row(
                "SELECT sig_hash, body_hash FROM nodes WHERE id = ?1 OR path = ?1 LIMIT 1",
                [&anchor.target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        match row {
            None => stale.push(format!("missing:{}", anchor.target)),
            Some((sig, body)) => {
                if !anchor.sig_hash.is_empty() && sig != anchor.sig_hash {
                    stale.push(format!("signature_changed:{}", anchor.target));
                } else if !anchor.body_hash.is_empty() && body != anchor.body_hash {
                    stale.push(format!("modified:{}", anchor.target));
                }
            }
        }
    }
    stale
}

pub struct RecordMemoryInput {
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub details: String,
    pub anchors: Vec<String>,
    pub tags: Vec<String>,
    pub agent: String,
}

pub fn record(root: &Path, input: RecordMemoryInput) -> Result<Value> {
    let root = project_root(root)?;
    validate_index_dir(&root)?;
    let kind = normalize_kind(&input.kind)?;
    // A CLI memory record can precede the first index.
    let git_warning = crate::git::initialize(&root)?;
    let with_warning = |mut value: Value| {
        if let Some(warning) = git_warning {
            value["warning"] = Value::String(warning);
        }
        value
    };
    if kind == "convention" {
        let rule = if input.summary.trim().is_empty() {
            input.title.trim()
        } else {
            input.summary.trim()
        };
        let conv = add_convention(&root, rule)?;
        return Ok(with_warning(json!({
            "kind": "convention", "rules_count": conv.rules.len(), "added": rule
        })));
    }

    let _guard = backup::lock(&root)?;
    mode::require_enabled(&root)?;
    let before = backup::Snapshot::local(&root)?;
    let db = crate::has_index(&root)
        .then(|| database(&root))
        .transpose()?;
    let entry = new_entry(&before.entries, db.as_ref(), kind, input)?;
    let mut next = before.clone();
    next.entries.push(entry.clone());
    backup::commit_edit(&root, &before, &next)?;
    Ok(with_warning(serde_json::to_value(entry)?))
}

fn new_entry(
    existing: &[MemoryEntry],
    db: Option<&Connection>,
    kind: &str,
    input: RecordMemoryInput,
) -> Result<MemoryEntry> {
    let rev = db
        .and_then(|db| index::last_change(db).ok().flatten())
        .map_or(0, |c| c.revision);

    let prefix = match kind {
        "decision" => "dec",
        "solved_bug" => "bug",
        _ => "iss",
    };
    let next_num = existing.iter().filter(|e| e.kind == kind).count() + 1;
    let hash = blake3::hash(input.title.as_bytes()).to_hex();
    // Imported IDs need not be contiguous.
    let id = (next_num..)
        .map(|n| format!("{prefix}-{n:03}-{}", &hash[..4]))
        .find(|id| !existing.iter().any(|entry| entry.id == *id))
        .context("Memory IDs exhausted")?;
    let ts = now();
    let anchors = snapshot_anchors(db, &input.anchors);

    let entry = MemoryEntry {
        id: id.clone(),
        kind: kind.to_string(),
        title: input.title.trim().to_string(),
        summary: input.summary.trim().to_string(),
        details: input.details.trim().to_string(),
        anchors,
        tags: input.tags,
        created_at: ts,
        updated_at: ts,
        revision: rev,
        status: "active".into(),
        agent: input.agent,
    };

    Ok(entry)
}

pub fn update_status(root: &Path, id: &str, status: &str) -> Result<MemoryEntry> {
    if !matches!(status.trim(), "active" | "archived" | "deleted") {
        bail!("Unsupported memory status");
    }
    let root = project_root(root)?;
    validate_index_dir(&root)?;
    let _guard = backup::lock(&root)?;
    mode::require_enabled(&root)?;
    let before = backup::Snapshot::local(&root)?;
    let mut next = before.clone();
    let Some(updated) = next.entries.iter_mut().find(|e| e.id == id) else {
        bail!("Memory entry {id:?} not found");
    };
    if updated.status != status.trim() {
        updated.status = status.trim().to_string();
        touch(updated);
    }
    let updated = updated.clone();
    backup::commit_edit(&root, &before, &next)?;
    Ok(updated)
}

fn touch(entry: &mut MemoryEntry) {
    // Distinguish an archive/restore pair within the same clock second.
    entry.updated_at = now().max(entry.updated_at.saturating_add(1));
}

pub fn sync_memory_index(db: &mut Connection, root: &Path) -> Result<()> {
    let _guard = backup::lock(root)?;
    if mode::load(root)?.disabled {
        return Ok(());
    }
    sync_locked(db, root, false)
}

fn sync_locked(db: &mut Connection, root: &Path, restored: bool) -> Result<()> {
    let entries = read_all_entries(root)?;
    let txn = db.transaction()?;
    if restored {
        // The next code revision clears this marker with the rest of the cache.
        txn.execute("DELETE FROM context_cache", [])?;
        txn.execute(
            "INSERT INTO context_cache SELECT 'memory-restore', revision, ?1, hex(randomblob(16))
             FROM revisions ORDER BY revision DESC LIMIT 1",
            [now()],
        )?;
    }
    txn.execute_batch("DELETE FROM memory_search;")?;
    let mut fts = txn.prepare(
        "INSERT INTO memory_search(mem_id, kind, title, body, anchors) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut existing_vecs: BTreeMap<String, String> = BTreeMap::new();
    {
        let mut s = txn.prepare("SELECT mem_id, text_hash FROM memory_vectors")?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        for r in rows {
            let (id, h) = r?;
            existing_vecs.insert(id, h);
        }
    }

    let mut active_ids = BTreeSet::new();
    let mut to_embed: Vec<(String, String, String, String)> = Vec::new();
    for entry in &entries {
        if entry.status != "active" {
            continue;
        }
        active_ids.insert(entry.id.as_str());
        let anchor_str = entry
            .anchors
            .iter()
            .map(|a| semantic::split_identifiers(&a.target))
            .collect::<Vec<_>>()
            .join(" ");
        let body_text = format!(
            "{} {} {}",
            entry.summary,
            entry.details,
            entry.tags.join(" ")
        );
        fts.execute(params![
            entry.id,
            entry.kind,
            semantic::split_identifiers(&entry.title),
            semantic::split_identifiers(&body_text),
            anchor_str
        ])?;

        let embed_doc = format!(
            "[{}] {} — {} ({})",
            entry.kind, entry.title, entry.summary, anchor_str
        );
        let hash = blake3::hash(embed_doc.as_bytes()).to_hex()[..16].to_string();
        if existing_vecs.get(&entry.id).is_none_or(|old| old != &hash) {
            to_embed.push((entry.id.clone(), entry.kind.clone(), hash, embed_doc));
        }
    }
    drop(fts);

    {
        let mut del = txn.prepare("DELETE FROM memory_vectors WHERE mem_id = ?1")?;
        for old in existing_vecs.keys() {
            if !active_ids.contains(old.as_str()) {
                del.execute([old])?;
            }
        }
        // A changed ID must never retain its previous vector if ONNX is offline.
        for (id, ..) in &to_embed {
            if existing_vecs.contains_key(id) {
                del.execute([id])?;
            }
        }
    }

    if !to_embed.is_empty() && semantic::is_semantic_available() {
        let texts: Vec<String> = to_embed.iter().map(|(_, _, _, doc)| doc.clone()).collect();
        if let Some(vecs) = semantic::embed_passages(&texts) {
            if restored && vecs.len() != to_embed.len() {
                bail!("Incomplete memory embeddings");
            }
            let mut ins = txn.prepare(
                "INSERT OR REPLACE INTO memory_vectors(mem_id, kind, text_hash, dims, vector) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for ((id, kind, hash, _), v) in to_embed.iter().zip(vecs.into_iter()) {
                let bytes: Vec<u8> = v.into_iter().map(|b| b as u8).collect();
                ins.execute(params![id, kind, hash, 384i64, bytes])?;
            }
        } else if restored {
            bail!("Could not embed restored memory");
        }
    }
    txn.commit()?;
    Ok(())
}

pub fn search_memory(
    root: &Path,
    db: Option<&Connection>,
    query: &str,
    anchor_paths_or_ids: &[String],
    limit: usize,
) -> Result<Vec<MemoryHit>> {
    let entries = read_all_entries(root)?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let by_id: BTreeMap<&str, &MemoryEntry> = entries
        .iter()
        .filter(|e| e.status == "active")
        .map(|e| (e.id.as_str(), e))
        .collect();
    let mut scores: BTreeMap<String, f64> = BTreeMap::new();

    // 1. Anchor overlap boost (if a symbol/file in context has a known bug or decision!)
    if !anchor_paths_or_ids.is_empty() {
        for entry in &entries {
            if entry.status != "active" {
                continue;
            }
            for anchor in &entry.anchors {
                if anchor_paths_or_ids.iter().any(|cand| {
                    cand == &anchor.target
                        || anchor.target.contains(cand.as_str())
                        || cand.contains(anchor.target.as_str())
                }) {
                    *scores.entry(entry.id.clone()).or_default() += 0.55;
                }
            }
        }
    }

    // 2. Lexical & FTS5 match
    let q_lower = query.trim().to_lowercase();
    let q_words: Vec<&str> = q_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .collect();
    for entry in &entries {
        if entry.status != "active" {
            continue;
        }
        let hay = format!(
            "{} {} {} {}",
            entry.title,
            entry.summary,
            entry.details,
            entry.tags.join(" ")
        )
        .to_lowercase();
        let matched = q_words.iter().filter(|w| hay.contains(*w)).count();
        if matched > 0 {
            *scores.entry(entry.id.clone()).or_default() +=
                0.25 * (matched as f64 / q_words.len().max(1) as f64);
        }
    }

    // 3. Semantic embedding similarity over memory vectors (skip cold ONNX load for exact path/symbol targets,
    // and enforce E5's >= 0.80 threshold so unrelated memories aren't injected into every query).
    let is_exact_path_or_sym =
        !q_lower.contains(char::is_whitespace) && (q_lower.contains('/') || q_lower.contains(':'));
    if let Some(conn) = db {
        if !q_lower.is_empty() && !is_exact_path_or_sym {
            if let Some(q_vec) = semantic::embed_query(query) {
                if let Ok(mut stmt) = conn.prepare("SELECT mem_id, vector FROM memory_vectors") {
                    if let Ok(rows) = stmt.query_map([], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                    }) {
                        for row in rows.flatten() {
                            let (id, blob) = row;
                            let d_vec: &[i8] = unsafe {
                                std::slice::from_raw_parts(blob.as_ptr() as *const i8, blob.len())
                            };
                            let sim = semantic::cosine_i8(&q_vec, d_vec);
                            if sim >= 0.805 {
                                *scores.entry(id).or_default() += sim * 0.65;
                            }
                        }
                    }
                }
            }
        }
    }

    let mut hits = Vec::new();
    for (id, mut score) in scores {
        let Some(&entry) = by_id.get(id.as_str()) else {
            continue;
        };
        let stale = db
            .map(|conn| check_stale_anchors(conn, entry))
            .unwrap_or_default();
        if !stale.is_empty() {
            score *= 0.65; // Downrank stale-anchored memories so fresh facts win
        }
        hits.push(MemoryHit {
            entry: entry.clone(),
            score,
            stale_anchors: stale,
        });
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(limit);
    Ok(hits)
}
