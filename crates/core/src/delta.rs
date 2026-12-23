use crate::{database, exports, index, index_dir, now, project_root, query, validate_index_dir};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionState {
    pub session_id: String,
    pub agent: String,
    pub last_revision: u64,
    pub updated_at: u64,
    /// Node IDs already delivered to this session at `last_revision` so unchanged items aren't repeated.
    #[serde(default)]
    pub seen_nodes: Vec<String>,
    /// Fingerprints of the details actually delivered for each node on this revision.
    #[serde(default)]
    pub seen_node_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) last_context: Option<DeliveredContext>,
    #[serde(default)]
    pub(crate) seen_notes: BTreeSet<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DeliveredContext {
    pub query_key: String,
    pub top_spans: Vec<String>,
    pub files: BTreeSet<String>,
    #[serde(default)]
    pub used_tokens: usize,
}

impl SessionState {
    pub(crate) fn record_delivery(
        &mut self,
        revision: u64,
        delivered_nodes: &[String],
        delivered_hashes: &BTreeMap<String, String>,
        last_context: Option<DeliveredContext>,
        delivered_notes: BTreeSet<String>,
    ) {
        if self.last_revision != revision {
            self.seen_nodes.clear();
            self.seen_node_hashes.clear();
            self.seen_notes.clear();
        }
        let mut seen: BTreeSet<_> = self.seen_nodes.drain(..).collect();
        for id in delivered_nodes {
            if seen.len() < 500 {
                seen.insert(id.clone());
            }
        }
        for (id, hash) in delivered_hashes {
            if self.seen_node_hashes.len() < 500 || self.seen_node_hashes.contains_key(id) {
                self.seen_node_hashes.insert(id.clone(), hash.clone());
            }
        }
        self.seen_nodes = seen.into_iter().collect();
        self.last_revision = revision;
        self.updated_at = now();
        self.last_context = last_context;
        self.seen_notes.extend(delivered_notes);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeltaReport {
    pub from_revision: u64,
    pub to_revision: u64,
    pub session_verified: bool,
    pub up_to_date: bool,
    pub files_added: Vec<String>,
    pub files_modified: Vec<String>,
    pub files_removed: Vec<String>,
    pub symbols_added: Vec<String>,
    pub signatures_changed: Vec<String>,
    pub bodies_changed: Vec<String>,
    pub symbols_removed: Vec<String>,
    pub architecture_added: Vec<String>,
    pub architecture_removed: Vec<String>,
    pub affected_tests: Vec<String>,
}

fn sessions_path(root: &Path) -> PathBuf {
    index_dir(root).join("runtime").join("sessions.jsonl")
}

pub fn read_sessions(root: &Path) -> Result<BTreeMap<String, SessionState>> {
    validate_index_dir(root)?;
    let path = sessions_path(root);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let mut map = BTreeMap::new();
    let reader = BufReader::new(fs::File::open(path)?);
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(state) = serde_json::from_str::<SessionState>(trimmed) {
            map.insert(state.session_id.clone(), state);
        }
    }
    Ok(map)
}

pub fn get_session(root: &Path, session_id: &str) -> Result<Option<SessionState>> {
    let sessions = read_sessions(root)?;
    Ok(sessions.get(session_id.trim()).cloned())
}

pub fn record_session_watermark(
    root: &Path,
    session_id: &str,
    agent: &str,
    revision: u64,
    delivered_nodes: &[String],
) -> Result<()> {
    record_session_context(
        root,
        session_id,
        agent,
        revision,
        delivered_nodes,
        &BTreeMap::new(),
        None,
        BTreeSet::new(),
    )
}

pub(crate) fn record_session_context(
    root: &Path,
    session_id: &str,
    agent: &str,
    revision: u64,
    delivered_nodes: &[String],
    delivered_hashes: &BTreeMap<String, String>,
    last_context: Option<DeliveredContext>,
    delivered_notes: BTreeSet<String>,
) -> Result<()> {
    let clean_id = session_id.trim();
    if clean_id.is_empty() {
        return Ok(());
    }
    let clean_root = project_root(root)?;
    let root = clean_root.as_path();
    validate_index_dir(root)?;
    let mut sessions = read_sessions(root)?;
    let state = sessions.entry(clean_id.to_string()).or_default();
    state.session_id = clean_id.to_string();
    state.agent = agent.to_string();
    state.record_delivery(
        revision,
        delivered_nodes,
        delivered_hashes,
        last_context,
        delivered_notes,
    );
    // Prune oldest sessions if > 60
    let mut list: Vec<SessionState> = sessions.into_values().collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    list.truncate(60);
    exports::write_jsonl_public(&sessions_path(root), &list)
}

/// Computes AST-level symbol, file, architecture, and test deltas since `since_rev` or `session_id`.
/// If `session_id` has never been seen and `since_rev` is `None`, `session_verified` is `false` so
/// callers know not to send a bare delta without baseline context.
pub fn compute_delta(
    root: &Path,
    since_rev: Option<u64>,
    session_id: Option<&str>,
) -> Result<DeltaReport> {
    let root = project_root(root)?;
    let db = database(&root)?;
    let latest = index::last_change(&db)?.context("Index is not ready")?;

    let mut session_verified = false;
    let base_rev = if let Some(explicit) = since_rev {
        session_verified = true;
        explicit
    } else if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
        if let Some(state) = get_session(&root, sid)? {
            session_verified = true;
            state.last_revision
        } else {
            latest.revision.saturating_sub(1)
        }
    } else {
        latest.revision.saturating_sub(1)
    };

    if base_rev >= latest.revision {
        return Ok(DeltaReport {
            from_revision: base_rev,
            to_revision: latest.revision,
            session_verified,
            up_to_date: true,
            ..DeltaReport::default()
        });
    }

    let mut stmt =
        db.prepare("SELECT data FROM revisions WHERE revision > ?1 ORDER BY revision ASC")?;
    let rows = stmt
        .query_map([base_rev], query::row_json_pub::<index::Change>)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut f_add = BTreeSet::new();
    let mut f_mod = BTreeSet::new();
    let mut f_rem = BTreeSet::new();
    let mut s_add = BTreeSet::new();
    let mut s_sig = BTreeSet::new();
    let mut s_body = BTreeSet::new();
    let mut s_rem = BTreeSet::new();
    let mut arch_add = BTreeSet::new();
    let mut arch_rem = BTreeSet::new();

    for rev in rows {
        if let Some(added) = rev.paths.get("added") {
            for p in added {
                f_rem.remove(p);
                f_add.insert(p.clone());
            }
        }
        if let Some(modified) = rev.paths.get("modified") {
            for p in modified {
                if !f_add.contains(p) {
                    f_mod.insert(p.clone());
                }
            }
        }
        if let Some(removed) = rev.paths.get("removed") {
            for p in removed {
                if !f_add.remove(p) {
                    f_mod.remove(p);
                    f_rem.insert(p.clone());
                }
            }
        }
        for s in rev.symbol_changes.added {
            s_rem.remove(&s);
            s_add.insert(s);
        }
        for s in rev.symbol_changes.signature_changed {
            if !s_add.contains(&s) {
                s_sig.insert(s);
            }
        }
        for s in rev.symbol_changes.body_changed {
            if !s_add.contains(&s) && !s_sig.contains(&s) {
                s_body.insert(s);
            }
        }
        for s in rev.symbol_changes.removed {
            if !s_add.remove(&s) {
                s_sig.remove(&s);
                s_body.remove(&s);
                s_rem.insert(s);
            }
        }
        if let Some(added) = rev.architecture.get("added") {
            for e in added {
                arch_rem.remove(e);
                arch_add.insert(e.clone());
            }
        }
        if let Some(removed) = rev.architecture.get("removed") {
            for e in removed {
                if !arch_add.remove(e) {
                    arch_rem.insert(e.clone());
                }
            }
        }
    }

    // Find affected tests for changed files/symbols
    let mut affected_tests = BTreeSet::new();
    let mut touched_paths: Vec<&String> = f_add.iter().chain(f_mod.iter()).take(16).collect();
    touched_paths.dedup();
    for path in touched_paths {
        let fid = atlas_contract::file_id(path);
        if let Ok(edges) =
            query::direct_edges_pub(&db, &fid, true, true, &["test", "file_dependency"], None, 8)
        {
            for edge in edges {
                let other = if edge.source == fid {
                    &edge.target
                } else {
                    &edge.source
                };
                if let Ok(Some(node)) = query::node_by_id_pub(&db, other) {
                    if node.kind == "test"
                        || node.span.path.contains("test")
                        || node.span.path.contains("spec")
                    {
                        affected_tests
                            .insert(format!("{}:{}", node.span.path, node.span.start_line));
                    }
                }
            }
        }
    }

    Ok(DeltaReport {
        from_revision: base_rev,
        to_revision: latest.revision,
        session_verified,
        up_to_date: false,
        files_added: f_add.into_iter().collect(),
        files_modified: f_mod.into_iter().collect(),
        files_removed: f_rem.into_iter().collect(),
        symbols_added: s_add.into_iter().take(40).collect(),
        signatures_changed: s_sig.into_iter().take(40).collect(),
        bodies_changed: s_body.into_iter().take(40).collect(),
        symbols_removed: s_rem.into_iter().take(40).collect(),
        architecture_added: arch_add.into_iter().take(25).collect(),
        architecture_removed: arch_rem.into_iter().take(25).collect(),
        affected_tests: affected_tests.into_iter().take(20).collect(),
    })
}
