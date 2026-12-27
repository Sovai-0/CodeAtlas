mod chain;
mod pack_session;
mod search;
mod topology;

pub use pack_session::ContextSession;
pub(crate) use search::searchable;
pub use topology::{PathHop, ShortestPath};

use chain::{
    add_test_candidate, build_evidence_chain, context_read_spans, edge_signal_score,
    exact_target_is_explicit, extract_chain_proofs, select_best_test_candidate,
    select_item_relations, EvidenceChain, EvidenceGoal,
};
use pack_session::{
    enforce_pack_budget, focus_fingerprint, indexed_hash, memory_fingerprint, note_fingerprint,
    refresh_pack_staleness, ContextSessionMode,
};
use search::{
    asks_for_edit, asks_for_implementation, frameworks_like_test, has_direct_evidence,
    has_flow_markers, is_supporting_node, is_test_node, is_test_term, is_tooling_node,
    path_in_scope, search_hybrid, tokens, RankedCandidate,
};
use topology::{
    caller_impact_info, compute_l0_topology, format_shortest_path_line, shortest_path_between,
};

use crate::{
    budget::{self, ContextLevel, SpanDeduplicator},
    database, delta, flow, format, index, index_dir, memory, now, project_name, semantic,
    source_path, Change, Config,
};
use anyhow::{bail, Context, Result};
use atlas_contract::{Edge, Graph, Node, Reference, Span, GRAPH_KINDS};
use rusqlite::{params, Connection, OptionalExtension, ToSql};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    time::Instant,
};

#[derive(Clone, Debug, Serialize)]
pub struct Overview {
    pub root: String,
    pub name: String,
    pub revision: u64,
    pub indexed_at: u64,
    pub files: usize,
    pub symbols: usize,
    pub edges: usize,
    pub unresolved: usize,
    pub semantic_enabled: bool,
    pub languages: BTreeMap<String, usize>,
    pub modules: Vec<String>,
    pub coverage: BTreeMap<String, usize>,
    pub diagnostics: usize,
    pub dependency_cycles: Vec<Vec<String>>,
    pub possibly_unreferenced_symbols: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub node: Node,
    pub snippet: String,
    pub reason: String,
    pub evidence: Span,
    #[serde(default)]
    pub score: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Source {
    pub path: String,
    pub language: String,
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
    pub stale: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ContextResult {
    pub query: String,
    pub level: String,
    pub max_tokens: usize,
    pub estimated_tokens: usize,
    pub acf: String,
    pub hits: Vec<Hit>,
    pub revision: u64,
    pub indexed_at: u64,
    pub stale: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_spans: Vec<Span>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_target: Option<CompactTarget>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactTarget {
    pub span: Span,
    pub path_in_query: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextItem {
    pub node: Node,
    pub score: f64,
    pub match_source: String,
    #[serde(default)]
    pub evidence_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_callers: Option<usize>,
    pub relations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relation_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_slice: Option<String>,
    #[serde(default)]
    pub seen_unchanged: bool,
    #[serde(default)]
    pub updated_since_seen: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContextPack {
    pub project: String,
    pub revision: u64,
    pub level: String,
    pub max_tokens: usize,
    pub used_tokens: usize,
    pub stale: bool,
    #[serde(default)]
    pub stale_files: BTreeSet<String>,
    pub small_repo_complete: bool,
    pub languages: BTreeMap<String, usize>,
    pub entry_points: Vec<String>,
    pub modules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subsystems: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hubs: Vec<String>,
    pub conventions: Vec<String>,
    #[serde(skip)]
    pub memories: Vec<memory::MemoryHit>,
    pub auto_delta: Option<delta::DeltaReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain_files: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proofs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_spans: Vec<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_excerpt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_evidence: Option<String>,
    #[serde(default)]
    pub repeat_unchanged: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repeat_spans: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub budget_exhausted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_target: Option<CompactTarget>,
    #[serde(default)]
    pub compact_coords_only: bool,
    #[serde(default)]
    pub omit_docs: bool,
    #[serde(default)]
    pub omit_next: bool,
    pub items: Vec<ContextItem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct GraphOptions {
    pub kind: String,
    pub center: Option<String>,
    pub depth: Option<usize>,
    pub limit: Option<usize>,
    pub query: Option<String>,
    pub language: Option<String>,
    pub confidence: Option<String>,
    pub group: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Dependencies,
    Callers,
    Callees,
    Flow,
    Impact,
    Tests,
}

pub fn overview(root: &Path) -> Result<Overview> {
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    overview_from(root, &tx)
}

pub(crate) fn overview_from(root: &Path, db: &Connection) -> Result<Overview> {
    let change = index::last_change(db)?.context("Index is not ready")?;
    let mut stmt =
        db.prepare("SELECT language, COUNT(*) FROM files GROUP BY language ORDER BY language")?;
    let languages = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = db.prepare("SELECT name FROM nodes WHERE kind = 'module' ORDER BY path")?;
    let modules = stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = db.prepare("SELECT kind, COUNT(*) FROM edges GROUP BY kind")?;
    let edge_kinds = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, usize>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let coverage = GRAPH_KINDS
        .into_iter()
        .map(|kind| {
            let set = view_kinds(kind);
            (
                kind.into(),
                edge_kinds
                    .iter()
                    .filter(|(edge, _)| set.contains(&edge.as_str()))
                    .map(|(_, count)| count)
                    .sum(),
            )
        })
        .collect();
    let diagnostics: usize = db.query_row(
        "SELECT COALESCE(SUM(diagnostics_count), 0) FROM files",
        [],
        |row| row.get(0),
    )?;
    Ok(Overview {
        root: root.display().to_string(),
        name: project_name(root),
        revision: change.revision,
        indexed_at: change.indexed_at,
        files: change.files,
        symbols: change.symbols,
        edges: change.edges,
        unresolved: change.unresolved,
        semantic_enabled: semantic::is_semantic_available(),
        languages,
        modules,
        coverage,
        diagnostics,
        dependency_cycles: change.dependency_cycles,
        possibly_unreferenced_symbols: change.possibly_unreferenced_symbols,
    })
}

pub(crate) fn view_kinds(kind: &str) -> &'static [&'static str] {
    match kind {
        "files" => &["file_dependency"],
        "dependencies" => &[
            "import",
            "inherits",
            "module_dependency",
            "dependency",
            "external_dependency",
        ],
        "calls" => &["call"],
        "architecture" => &[
            "module_member",
            "module_dependency",
            "entry_point",
            "route",
            "asset",
        ],
        "dataflow" => &["dataflow", "database"],
        "api" => &["route", "api_client", "database"],
        "impact" => &[
            "import",
            "call",
            "inherits",
            "test",
            "references",
            "api_client",
            "database",
            "asset",
        ],
        "tests" => &["test"],
        _ => &[],
    }
}

pub(crate) fn row_json_pub<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<T> {
    row_json(row)
}

pub(crate) fn row_json<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<T> {
    let data: String = row.get(0)?;
    serde_json::from_str(&data).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

pub fn get_node(root: &Path, query: &str) -> Result<Node> {
    resolve_node(&database(root)?, query)
}

pub(crate) fn node_by_id_pub(db: &Connection, id: &str) -> Result<Option<Node>> {
    node_by_id(db, id)
}

pub(crate) fn node_by_id(db: &Connection, id: &str) -> Result<Option<Node>> {
    Ok(db
        .query_row("SELECT data FROM nodes WHERE id = ?1", [id], row_json)
        .optional()?)
}

pub(crate) fn resolve_node(db: &Connection, query: &str) -> Result<Node> {
    let normalized = query.trim().replace('\\', "/");
    if let Some(node) = node_by_id(db, &normalized)? {
        return Ok(node);
    }
    let known_id_prefix = [
        "symbol:",
        "file:",
        "module:",
        "route:",
        "api_client:",
        "database:",
        "test:",
        "asset:",
        "entry_point:",
        "external_dependency:",
    ]
    .iter()
    .any(|p| normalized.starts_with(p));
    if !known_id_prefix {
        if let Some((path_part, sym_part)) = normalized
            .rsplit_once('#')
            .or_else(|| normalized.rsplit_once(':'))
        {
            if !path_part.is_empty() && !sym_part.is_empty() && !path_part.ends_with(':') {
                let suffix = format!("%{}", escape_like(path_part));
                if let Ok(line_no) = sym_part.split('-').next().unwrap_or("").parse::<u32>() {
                    let mut l_stmt = db.prepare_cached(
                        r"SELECT data FROM nodes
                          WHERE (path = ?1 COLLATE NOCASE OR path LIKE ?2 ESCAPE '\')
                            AND start_line <= ?3 AND end_line >= ?3
                          ORDER BY (kind = 'file') ASC, (end_line - start_line) ASC LIMIT 1",
                    )?;
                    if let Some(node) = l_stmt
                        .query_row(params![path_part, suffix, line_no], row_json::<Node>)
                        .optional()?
                    {
                        return Ok(node);
                    }
                } else {
                    let mut ps_stmt = db.prepare_cached(
                        r"SELECT data FROM nodes
                          WHERE (path = ?1 COLLATE NOCASE OR path LIKE ?2 ESCAPE '\')
                            AND (name = ?3 COLLATE NOCASE OR qualified_name = ?3 COLLATE NOCASE)
                          ORDER BY (path = ?1 COLLATE NOCASE) DESC, id LIMIT 1",
                    )?;
                    if let Some(node) = ps_stmt
                        .query_row(params![path_part, suffix, sym_part], row_json::<Node>)
                        .optional()?
                    {
                        return Ok(node);
                    }
                }
            }
        }
    }
    let mut stmt = db.prepare_cached(
        "SELECT data FROM nodes WHERE (name = ?1 COLLATE NOCASE)
         OR (qualified_name = ?1 COLLATE NOCASE)
         OR (path = ?1 COLLATE NOCASE AND kind IN ('file','module'))
         ORDER BY (path = ?1 COLLATE NOCASE) DESC, (kind = 'file') ASC, path, id LIMIT 10",
    )?;
    let found = stmt
        .query_map([&normalized], row_json)?
        .collect::<rusqlite::Result<Vec<Node>>>()?;
    match found.as_slice() {
        [single] => Ok(single.clone()),
        [first, ..]
            if matches!(first.kind.as_str(), "file" | "module")
                && first.span.path.eq_ignore_ascii_case(&normalized) =>
        {
            Ok(first.clone())
        }
        [] => bail!("No indexed node matches {query:?}. Try atlas_search first"),
        many => bail!(
            "Ambiguous target {query:?}. Use one of these IDs: {}",
            many.iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn search(root: &Path, query: &str, limit: usize) -> Result<Vec<Hit>> {
    search_filtered(root, query, "all", limit)
}

pub fn search_filtered(root: &Path, query: &str, mode: &str, limit: usize) -> Result<Vec<Hit>> {
    let policy = memory::mode::load(root)?;
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    let hits = search_hybrid(&tx, Some(root), query, mode, limit.clamp(1, 60), &[], false)?;
    let mut out = Vec::with_capacity(hits.len());
    for cand in hits {
        let mut h = make_hit(
            &tx,
            cand.node,
            cand.reason,
            cand.evidence_line.saturating_sub(2).max(1),
            cand.evidence_line.saturating_add(4),
        )?;
        h.score = cand.score;
        out.push(h);
    }
    policy.check(root)?;
    Ok(out)
}

pub(crate) fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub(crate) fn stored_file(db: &Connection, path: &str) -> Result<Option<(String, String, String)>> {
    Ok(db
        .query_row(
            "SELECT language, text, hash FROM files WHERE path = ?1",
            [path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?)
}

fn make_hit(db: &Connection, node: Node, reason: String, start: u32, end: u32) -> Result<Hit> {
    let (snippet, end) = stored_file(db, &node.span.path)?
        .map_or((String::new(), start), |(_, text, _)| {
            slice(&text, start, end)
        });
    let evidence = Span {
        path: node.span.path.clone(),
        start_line: start,
        end_line: end,
    };
    Ok(Hit {
        node,
        snippet,
        reason,
        evidence,
        score: 0.0,
    })
}

pub(crate) fn slice(text: &str, start: u32, end: u32) -> (String, u32) {
    let mut lines = Vec::new();
    for line in text
        .lines()
        .skip((start - 1) as usize)
        .take((end - start + 1) as usize)
    {
        lines.push(line.chars().take(1000).collect::<String>());
    }
    let last = start + lines.len().saturating_sub(1) as u32;
    (lines.join("\n"), last)
}

pub(crate) fn is_stale(root: &Path, path: &str, hash: &str) -> bool {
    let bytes = source_path(root, path).ok().and_then(|file| {
        let max = Config::read(root).map_or(1_048_576, |config| config.max_file_bytes);
        index::read_file(&file, max).ok().flatten()
    });
    bytes.is_none_or(|bytes| blake3::hash(&bytes).to_hex().as_str() != hash)
}

pub fn source(root: &Path, path: &str, start: Option<u32>, end: Option<u32>) -> Result<Source> {
    let path = path.replace('\\', "/");
    let db = database(root)?;
    let (language, text, hash) = stored_file(&db, &path)?.context("Source path is not indexed")?;
    let start = start.unwrap_or(1).max(1);
    let end = end
        .unwrap_or(start.saturating_add(119))
        .clamp(start, start.saturating_add(499));
    let (text, end) = slice(&text, start, end);
    Ok(Source {
        stale: is_stale(root, &path, &hash),
        path,
        language,
        start_line: start,
        end_line: end,
        text,
    })
}

/// Primary v0.4+ progressive context builder supporting L0..L4, BPE-budgeted context,
/// query-intent routing, inline feature chains + `[proof]` micro-evidence + verification tests,
/// shortest-path A↔B bridging, hub blast-radius badges, and `/compact`-safe session dedup.
pub fn build_context_pack(
    root: &Path,
    query: &str,
    level: ContextLevel,
    max_tokens: usize,
    session_id: Option<&str>,
    since_rev: Option<u64>,
    scope_paths: &[String],
) -> Result<ContextPack> {
    let session = session_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map_or(ContextSessionMode::Stateless, ContextSessionMode::Explicit);
    build_context(
        root,
        query,
        level,
        max_tokens,
        session,
        since_rev,
        scope_paths,
    )
}

pub(crate) fn build_context(
    root: &Path,
    query: &str,
    level: ContextLevel,
    max_tokens: usize,
    mut session: ContextSessionMode<'_>,
    since_rev: Option<u64>,
    scope_paths: &[String],
) -> Result<ContextPack> {
    let clean_root = crate::project_root(root)?;
    let root = clean_root.as_path();
    let db = database(root)?;
    let rev = index::last_change(&db)?.context("Index is not ready")?;
    let max_tokens = max_tokens.min(100_000);
    let detail_key =
        serde_json::to_string(&("context-v10", level.as_str(), max_tokens, scope_paths))?;
    let mut query_key = serde_json::to_string(&(&detail_key, query.trim()))?;
    query_key.push_str(":ranking-v7");
    // Invalidate L2 read plans and repeat shortcuts, not delivered symbol fingerprints.
    if level == ContextLevel::L2 {
        query_key.push_str(":read-v4");
    }
    let mode = memory::mode::load(root)?;
    query_key.push_str(&mode.epoch);
    // Invalidate same-query shortcuts after restore without forgetting delivered code.
    let restore_marker = db
        .query_row(
            "SELECT payload FROM context_cache WHERE cache_key = 'memory-restore' AND revision = ?1",
            [rev.revision],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(marker) = &restore_marker {
        query_key.push_str(marker);
    }

    let prev_session = session.previous(root, &db, &rev)?;

    if since_rev.is_none() {
        if let Some(last) = prev_session
            .as_ref()
            .filter(|prev| prev.last_revision == rev.revision)
            .and_then(|prev| prev.last_context.as_ref())
            .filter(|last| last.query_key == query_key)
        {
            let mut any_stale = false;
            for path in &last.files {
                if indexed_hash(&db, path)?.is_none_or(|hash| is_stale(root, path, &hash)) {
                    any_stale = true;
                    break;
                }
            }
            if !any_stale {
                let mut repeat_pack = ContextPack {
                    project: project_name(root),
                    revision: rev.revision,
                    level: level.as_str().into(),
                    max_tokens,
                    repeat_unchanged: true,
                    repeat_spans: last.top_spans.clone(),
                    ..ContextPack::default()
                };
                enforce_pack_budget(&mut repeat_pack, query);
                if !repeat_pack.budget_exhausted && repeat_pack.used_tokens < last.used_tokens {
                    mode.check(root)?;
                    return Ok(repeat_pack);
                }
            }
        }
    }

    let use_cache = !matches!(session, ContextSessionMode::Explicit(_))
        && prev_session.is_none()
        && since_rev.is_none();
    let cache_key = format!("{}:{query_key}", rev.revision);
    let cache_hash = blake3::hash(cache_key.as_bytes()).to_hex().to_string();
    if use_cache {
        if let Ok(Some(cached_json)) = db
            .query_row(
                "SELECT payload FROM context_cache WHERE cache_key = ?1 AND revision = ?2",
                params![&cache_hash, rev.revision],
                |r| r.get::<_, String>(0),
            )
            .optional()
        {
            if let Ok(mut cached_pack) = serde_json::from_str::<ContextPack>(&cached_json) {
                let anchor_keys: Vec<String> = cached_pack
                    .items
                    .iter()
                    .flat_map(|i| [i.node.id.clone(), i.node.span.path.clone()])
                    .collect();
                cached_pack.memories =
                    memory::search_memory(root, Some(&db), query, &anchor_keys, 3)
                        .unwrap_or_default();
                refresh_pack_staleness(root, &db, &mut cached_pack)?;
                enforce_pack_budget(&mut cached_pack, query);
                session.remember(
                    root,
                    &mode.epoch,
                    &cached_pack,
                    query_key,
                    &detail_key,
                    since_rev,
                    BTreeSet::new(),
                );
                mode.check(root)?;
                return Ok(cached_pack);
            }
        }
    }

    let seen_notes = prev_session
        .as_ref()
        .filter(|p| p.last_revision == rev.revision)
        .map(|p| &p.seen_notes);
    let conventions = memory::read_conventions(root)
        .map(|c| {
            c.rules
                .into_iter()
                .take(6)
                .filter(|rule| {
                    seen_notes
                        .is_none_or(|seen| !seen.contains(&(note_fingerprint(rule) + &mode.epoch)))
                })
                .collect()
        })
        .unwrap_or_default();
    let unseen_memories = |anchors: &[String]| {
        let mut hits =
            memory::search_memory(root, Some(&db), query, anchors, 3).unwrap_or_default();
        if let Some(seen) = seen_notes {
            hits.retain(|hit| {
                if seen.contains(&(memory_fingerprint(hit) + &mode.epoch)) {
                    return false;
                }
                // Explicit sessions from earlier builds stored only ID, date and anchors.
                restore_marker.is_some()
                    || !mode.epoch.is_empty()
                    || !seen.contains(&note_fingerprint(&format!(
                        "{:?}",
                        (&hit.entry.id, hit.entry.updated_at, &hit.stale_anchors)
                    )))
            });
        }
        hits
    };

    let auto_delta = if scope_paths.is_empty()
        && (since_rev.is_some()
            || prev_session
                .as_ref()
                .is_some_and(|prev| prev.last_revision < rev.revision))
    {
        let (base, id) = match session {
            ContextSessionMode::Explicit(id) => (since_rev, Some(id)),
            _ => (
                since_rev.or_else(|| {
                    prev_session
                        .as_ref()
                        .filter(|p| p.last_revision < rev.revision)
                        .map(|p| p.last_revision)
                }),
                None,
            ),
        };
        delta::compute_delta(root, base, id)
            .ok()
            .filter(|d| d.session_verified && !d.up_to_date)
    } else {
        None
    };

    if level == ContextLevel::L0 {
        let ov = overview_from(root, &db)?;
        let (subsystems, hubs) = compute_l0_topology(&db, scope_paths)?;
        let mut ep_stmt = db.prepare(
            "SELECT name, path, start_line FROM nodes
             WHERE kind IN ('route', 'api_route', 'entry_point') ORDER BY path, start_line",
        )?;
        let rows = ep_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
            ))
        })?;
        let mut entry_points = Vec::new();
        let mut entry_files = BTreeSet::new();
        for row in rows {
            let (name, path, line) = row?;
            if path_in_scope(&path, scope_paths) {
                entry_points.push(format!("{name} ({path}:{line})"));
                entry_files.insert(path);
                if entry_points.len() == 15 {
                    break;
                }
            }
        }
        let memories = unseen_memories(&[]);
        let mut pack = ContextPack {
            project: project_name(root),
            revision: rev.revision,
            level: "L0".into(),
            max_tokens,
            used_tokens: 0,
            stale: false,
            small_repo_complete: ov.files <= 12,
            languages: ov.languages,
            entry_points,
            modules: if scope_paths.is_empty() && subsystems.is_empty() {
                ov.modules
            } else {
                Vec::new()
            },
            subsystems,
            hubs,
            conventions,
            memories,
            auto_delta,
            ..ContextPack::default()
        };
        enforce_pack_budget(&mut pack, query);
        session.remember(
            root,
            &mode.epoch,
            &pack,
            query_key,
            &detail_key,
            since_rev,
            entry_files,
        );
        mode.check(root)?;
        return Ok(pack);
    }

    let small_repo = rev.files > 0 && rev.files <= 10 && query.trim().is_empty();
    let trimmed_q = query.trim().trim_start_matches("./").replace('\\', "/");
    let single_token_q = !trimmed_q.is_empty() && !trimmed_q.contains(char::is_whitespace);
    let is_flow = has_flow_markers(query);
    let edit_intent = asks_for_edit(query);
    let exact_target = if single_token_q && trimmed_q.contains(['/', ':', '#']) {
        resolve_node(&db, &trimmed_q).ok()
    } else {
        None
    };
    let implementation_first = exact_target.as_ref().map_or_else(
        || asks_for_implementation(query),
        |node| !is_supporting_node(node),
    );
    let compact_navigation = implementation_first
        && !is_flow
        && !small_repo
        && exact_target.is_none()
        && matches!(level, ContextLevel::L1 | ContextLevel::L2);

    let mut candidates: Vec<RankedCandidate> = if small_repo {
        let mut stmt = db.prepare(
            "SELECT data FROM nodes WHERE kind NOT IN ('module', 'external_dependency')
             ORDER BY path, start_line",
        )?;
        let mut map = Vec::new();
        for row in stmt.query_map([], row_json::<Node>)? {
            let node = row?;
            if path_in_scope(&node.span.path, scope_paths) {
                map.push(RankedCandidate {
                    evidence_line: node.span.start_line,
                    lexical_terms: 0,
                    node,
                    score: 1.0,
                    reason: "repo_map".into(),
                });
                if map.len() == 24 {
                    break;
                }
            }
        }
        map
    } else if let Some(resolved) = exact_target {
        if !path_in_scope(&resolved.span.path, scope_paths) {
            Vec::new()
        } else if resolved.kind == "file" {
            let syms = nodes_in_file(&db, &resolved.span.path, 8)?;
            if syms.is_empty() {
                vec![RankedCandidate {
                    evidence_line: resolved.span.start_line,
                    lexical_terms: 0,
                    node: resolved,
                    score: 1.0,
                    reason: "exact_file".into(),
                }]
            } else {
                syms.into_iter()
                    .enumerate()
                    .map(|(i, n)| RankedCandidate {
                        evidence_line: n.span.start_line,
                        lexical_terms: 0,
                        node: n,
                        score: (1.0 - (i as f64) * 0.04).max(0.6),
                        reason: "exact_file".into(),
                    })
                    .collect()
            }
        } else {
            let mut exact_list = vec![RankedCandidate {
                evidence_line: resolved.span.start_line,
                lexical_terms: 0,
                node: resolved.clone(),
                score: 1.0,
                reason: "exact_symbol".into(),
            }];
            let neigh_edges = direct_edges(
                &db,
                &resolved.id,
                true,
                true,
                &["route", "call", "database", "api_client"],
                None,
                16,
            )?;
            let mut scored_neigh: Vec<(i32, Node)> = Vec::new();
            let mut seen_n = BTreeSet::new();
            seen_n.insert(resolved.id.clone());
            for e in neigh_edges {
                let incoming = e.target == resolved.id;
                let oid = if incoming { &e.source } else { &e.target };
                if !seen_n.insert(oid.clone()) {
                    continue;
                }
                if let Some(onode) = node_by_id(&db, oid)? {
                    if !matches!(onode.kind.as_str(), "file" | "module")
                        && !is_test_node(&onode)
                        && (!implementation_first || !is_tooling_node(&onode))
                        && path_in_scope(&onode.span.path, scope_paths)
                    {
                        scored_neigh
                            .push((edge_signal_score(&e, &resolved, &onode, incoming), onode));
                    }
                }
            }
            scored_neigh.sort_by(|a, b| b.0.cmp(&a.0));
            for (idx, (_, n)) in scored_neigh.into_iter().take(3).enumerate() {
                exact_list.push(RankedCandidate {
                    evidence_line: n.span.start_line,
                    lexical_terms: 0,
                    node: n,
                    score: 0.78 - (idx as f64) * 0.06,
                    reason: "direct_flow".into(),
                });
            }
            exact_list
        }
    } else {
        let top_k = match level {
            ContextLevel::L1 | ContextLevel::L2 => {
                if is_flow {
                    11
                } else {
                    8
                }
            }
            ContextLevel::L3 => 12,
            ContextLevel::L4 => 18,
            ContextLevel::L0 => 0,
        };
        search_hybrid(
            &db,
            Some(root),
            query,
            "all",
            top_k,
            scope_paths,
            implementation_first,
        )?
    };

    let goal = EvidenceGoal::from_query(query);
    let is_exact = exact_target_is_explicit(&candidates);
    let compact_chain =
        level == ContextLevel::L2 && implementation_first && !is_exact && !small_repo;
    let chain_search = level.includes_graph() && (compact_chain || is_flow || is_exact);
    let query_words = tokens(query);
    let mut container_methods: BTreeMap<String, Node> = BTreeMap::new();
    if !is_exact && !small_repo {
        for cand in candidates.iter().take(5) {
            if is_oop_container_at_header(cand) {
                if let Ok(Some(method)) = resolve_oop_container_method(
                    &db,
                    &cand.node,
                    &candidates,
                    &query_words,
                    scope_paths,
                ) {
                    container_methods.insert(cand.node.id.clone(), method);
                }
            }
        }
    }
    let mut candidate_affinity: BTreeMap<String, i32> = candidates
        .iter()
        .filter(|c| {
            c.score >= 0.45
                && !matches!(c.node.kind.as_str(), "file" | "module")
                && !is_test_node(&c.node)
        })
        .map(|c| (c.node.id.clone(), ((c.score * 22.0) as i32).max(6)))
        .collect();
    for (cid, method) in &container_methods {
        if let Some(&aff) = candidate_affinity.get(cid) {
            candidate_affinity.entry(method.id.clone()).or_insert(aff);
        }
    }
    let mut chain = EvidenceChain::default();
    let mut best_chain = None;
    if chain_search {
        let viable_indices: Vec<usize> = candidates
            .iter()
            .enumerate()
            .filter(|(_, candidate)| {
                has_direct_evidence(candidate)
                    && !matches!(candidate.node.kind.as_str(), "file" | "module" | "type")
                    && !is_test_node(&candidate.node)
                    && (!implementation_first || !is_supporting_node(&candidate.node))
            })
            .map(|(index, _)| index)
            .take(if compact_chain { 3 } else { 1 })
            .collect();
        for index in viable_indices {
            let candidate = &candidates[index];
            let seed_node = container_methods
                .get(&candidate.node.id)
                .unwrap_or(&candidate.node);
            let evidence = build_evidence_chain(
                &db,
                seed_node,
                scope_paths,
                implementation_first,
                query,
                if compact_chain && goal != EvidenceGoal::Navigate && !is_flow {
                    3
                } else {
                    2
                },
                goal,
                &candidate_affinity,
            )?;
            let score = (candidate.score * 120.0) as i32
                + if goal == EvidenceGoal::Navigate {
                    (evidence.relevance / 3).min(24)
                } else {
                    evidence.relevance
                };
            if best_chain.is_none_or(|(_, best_score)| score > best_score) {
                chain = evidence;
                best_chain = Some((index, score));
            }
        }
        if let Some((index, _)) = best_chain {
            let anchor = candidates.remove(index);
            candidates.insert(0, anchor);
        }

        // Weighted Shortest-Path A↔B Bridge: when a query matches two distinct non-test poles
        // from different files (or distinct OOP containers) and the second pole is not yet covered in `[chain]`, connect them!
        if candidates.len() >= 2 && (is_flow || chain.lines.is_empty()) {
            let first = &candidates[0];
            let first_pole = container_methods.get(&first.node.id).unwrap_or(&first.node);
            if let Some(second) = candidates.iter().skip(1).find(|c| {
                let second_pole = container_methods.get(&c.node.id).unwrap_or(&c.node);
                c.score >= 0.58
                    && has_direct_evidence(c)
                    && !is_test_node(&c.node)
                    && !matches!(c.node.kind.as_str(), "file" | "module" | "type")
                    && (c.node.span.path != first.node.span.path
                        || (container_methods.contains_key(&first.node.id)
                            && first_pole.id != second_pole.id))
                    && !chain.files.iter().any(|(p, _)| *p == second_pole.span.path)
            }) {
                let second_pole = container_methods
                    .get(&second.node.id)
                    .unwrap_or(&second.node);
                if let Ok(Some(bridge)) =
                    shortest_path_between(&db, first_pole, second_pole, 5, scope_paths)
                {
                    if (1..=5).contains(&bridge.hops.len()) {
                        if let Some((bridge_line, bridge_files)) =
                            format_shortest_path_line(&bridge)
                        {
                            let prefix = if chain.lines.is_empty() {
                                ""
                            } else {
                                "bridge "
                            };
                            chain.lines.insert(0, format!("{prefix}{bridge_line}"));
                            for f in bridge_files {
                                if !chain.files.iter().any(|(p, _)| *p == f.0) {
                                    chain.files.push(f);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if compact_navigation && candidates.len() > 4 {
        if !candidates[..4]
            .iter()
            .any(|candidate| is_test_node(&candidate.node))
        {
            if let Some(index) = candidates
                .iter()
                .position(|candidate| is_test_node(&candidate.node))
            {
                candidates.swap(3, index);
            }
        }
        candidates.truncate(4);
    }

    let anchor_keys: Vec<String> = candidates
        .iter()
        .flat_map(|c| [c.node.id.clone(), c.node.span.path.clone()])
        .collect();
    let memories = unseen_memories(&anchor_keys);

    let include_execution_edges = best_chain.is_some() && !compact_chain;
    if compact_chain
        && best_chain.is_some()
        && chain.test_span.is_none()
        && (goal == EvidenceGoal::Diagnose || tokens(query).iter().any(|term| is_test_term(term)))
    {
        if let Some(anchor_cand) = candidates.first() {
            let anchor_node = anchor_cand.node.clone();
            let mut test_pool: Vec<RankedCandidate> = candidates
                .iter()
                .filter(|c| is_test_node(&c.node))
                .cloned()
                .collect();
            let extra_tests = search_hybrid(
                &db,
                Some(root),
                &format!("{query} {} test", anchor_node.name),
                "all",
                12,
                scope_paths,
                false,
            )?;
            for t in extra_tests {
                if !test_pool
                    .iter()
                    .any(|existing| existing.node.id == t.node.id)
                {
                    test_pool.push(t);
                }
            }
            if let Some((best_test, test_line)) =
                select_best_test_candidate(&db, &test_pool, &anchor_node, scope_paths, query, goal)?
            {
                add_test_candidate(&mut chain, &best_test, test_line);
            }
        }
    }
    let compact_chain_has_test = compact_chain && chain.test_span.is_some();
    if compact_chain_has_test {
        let anchor = candidates.remove(0);
        candidates.retain(|candidate| {
            !is_test_node(&candidate.node)
                && !matches!(candidate.node.kind.as_str(), "file" | "module" | "type")
                && candidate.score >= 0.48
                && has_direct_evidence(candidate)
                && !chain
                    .files
                    .iter()
                    .any(|(path, _)| *path == candidate.node.span.path)
        });
        candidates.truncate(2);
        candidates.insert(0, anchor);
    }
    let has_test_focus = candidates
        .iter()
        .any(|candidate| is_test_node(&candidate.node));
    let missing_evidence = if level != ContextLevel::L2 || small_repo {
        None
    } else if candidates
        .first()
        .is_none_or(|c| !has_direct_evidence(c) && !is_exact)
    {
        Some("target".into())
    } else if compact_chain && goal == EvidenceGoal::Write && !chain.confirmed_write {
        Some("write".into())
    } else if compact_chain && goal == EvidenceGoal::Diagnose && chain.reads.is_empty() {
        Some("relation".into())
    } else {
        None
    };
    // When S1 is an OOP class/struct container matched only at its header, aim `[read]` at its
    // primary active method rather than 30+ lines of fields/imports at the top of the class.
    if !is_exact && !small_repo {
        if let Some(first_id) = candidates.first().map(|c| c.node.id.clone()) {
            if let Some(primary_method) = container_methods.get(&first_id) {
                if primary_method.span.path == candidates[0].node.span.path {
                    candidates[0].evidence_line = primary_method.span.start_line;
                } else if !chain
                    .reads
                    .iter()
                    .any(|s| s.path == primary_method.span.path)
                {
                    chain.reads.insert(0, primary_method.span.clone());
                }
            }
        }
    }

    let read_spans = if level == ContextLevel::L2 && !small_repo {
        context_read_spans(&db, &candidates, &chain, query, goal)?
    } else {
        Vec::new()
    };
    let proofs = if level == ContextLevel::L2 && !small_repo && !chain.lines.is_empty() {
        extract_chain_proofs(&db, &candidates, &chain, scope_paths)?
    } else {
        Vec::new()
    };

    let mut pack = ContextPack {
        project: project_name(root),
        revision: rev.revision,
        level: level.as_str().into(),
        max_tokens,
        used_tokens: 0,
        stale: false,
        small_repo_complete: small_repo,
        conventions,
        memories,
        auto_delta,
        chain: chain.lines,
        chain_files: chain.files,
        proofs,
        read_spans,
        missing_evidence,
        ..ContextPack::default()
    };

    let prev_hashes = prev_session
        .as_ref()
        .filter(|p| p.last_revision == rev.revision)
        .map(|p| &p.seen_node_hashes);

    let mut span_dedup = SpanDeduplicator::default();

    for (index, cand) in candidates.into_iter().enumerate() {
        let path = cand.node.span.path.clone();
        let (mut relations, mut relation_files) = if level.includes_graph()
            && (include_execution_edges
                || (index == 0 && !has_test_focus && !compact_chain_has_test))
        {
            select_item_relations(
                &db,
                &cand.node,
                scope_paths,
                implementation_first,
                include_execution_edges,
            )?
        } else {
            (Vec::new(), Vec::new())
        };

        let hub_callers = if level.includes_graph() && index < 3 {
            let (caller_count, impact_samples) =
                caller_impact_info(&db, &cand.node, scope_paths, edit_intent && index == 0)?;
            if edit_intent && index == 0 {
                for (rel_line, rel_file) in impact_samples {
                    if !relations.contains(&rel_line) {
                        relations.push(rel_line);
                        relation_files.push(rel_file);
                    }
                }
            }
            (caller_count >= 5).then_some(caller_count)
        } else {
            None
        };

        let mut code_slice = None;
        if level.includes_code() && !(level == ContextLevel::L3 && cand.reason == "direct_flow") {
            let start = cand.node.span.start_line.max(1);
            let max_lines = if level == ContextLevel::L4 { 120 } else { 36 };
            let end = cand
                .node
                .span
                .end_line
                .max(start)
                .min(start.saturating_add(max_lines));
            if span_dedup.claim(&path, start, end) {
                if let Some((_, full_text, _)) = stored_file(&db, &path)? {
                    code_slice = Some(slice(&full_text, start, end).0);
                }
            }
        }

        pack.items.push(ContextItem {
            node: cand.node,
            score: cand.score,
            match_source: cand.reason,
            evidence_line: cand.evidence_line,
            hub_callers,
            relations,
            relation_files,
            code_slice,
            seen_unchanged: false,
            updated_since_seen: false,
        });
    }

    refresh_pack_staleness(root, &db, &mut pack)?;
    if let Some(previous) = prev_hashes {
        for item in &mut pack.items {
            let Some(old) = previous.get(&item.node.id) else {
                continue;
            };
            let item_stale = pack.stale_files.contains(&item.node.span.path)
                || item
                    .relation_files
                    .iter()
                    .any(|path| pack.stale_files.contains(path));
            item.updated_since_seen = item_stale;
            if !item_stale && *old == focus_fingerprint(item, &detail_key) {
                item.seen_unchanged = true;
                item.relations.clear();
                item.code_slice = None;
            }
        }
    }
    if level == ContextLevel::L2
        && max_tokens >= 900
        && !pack.small_repo_complete
        && !pack.stale
        && pack
            .items
            .first()
            .is_some_and(|first| !first.seen_unchanged && !is_supporting_node(&first.node))
    {
        if let Some(primary_span) = pack
            .read_spans
            .first()
            .filter(|s| !frameworks_like_test(&s.path) && s.end_line >= s.start_line)
        {
            if let Some((_, full_text, _)) = stored_file(&db, &primary_span.path)? {
                let mut end_line = primary_span
                    .end_line
                    .min(primary_span.start_line.saturating_add(31));
                // Merge an immediately adjacent second span in the same file when compact (e.g. type + validator)
                if let Some(second) = pack.read_spans.get(1) {
                    if second.path == primary_span.path
                        && second.start_line <= end_line.saturating_add(1)
                        && second.end_line.saturating_sub(primary_span.start_line) <= 42
                    {
                        end_line = second.end_line;
                    }
                }
                let src_lines: Vec<&str> = full_text.lines().collect();
                let s_idx =
                    (primary_span.start_line.saturating_sub(1) as usize).min(src_lines.len());
                let e_idx = (end_line as usize).min(src_lines.len());
                if s_idx < e_idx {
                    let mut excerpt = format!("{}:{}-{}\n", primary_span.path, s_idx + 1, e_idx);
                    for (offset, line_text) in src_lines[s_idx..e_idx].iter().enumerate() {
                        excerpt.push_str(&format!("{}: {}\n", s_idx + 1 + offset, line_text));
                    }
                    if budget::count_tokens(&excerpt) <= 340 {
                        pack.primary_excerpt = Some(excerpt);
                        let projected = budget::count_tokens(&format::render_context_acf(&pack));
                        if projected > (max_tokens * 82 / 100) {
                            pack.primary_excerpt = None;
                        }
                    }
                }
            }
        }
    }
    enforce_pack_budget(&mut pack, query);

    session.remember(
        root,
        &mode.epoch,
        &pack,
        query_key,
        &detail_key,
        since_rev,
        BTreeSet::new(),
    );
    if use_cache
        && !pack.stale
        && !pack.compact_coords_only
        && !pack.budget_exhausted
        && pack.compact_target.is_none()
    {
        // A delayed cache write must never recreate an index cleared by Desktop.
        if let Ok(rw_db) = Connection::open_with_flags(
            index_dir(root).join("index.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        ) {
            if let Ok(payload) = serde_json::to_string(&pack) {
                let _ = rw_db.execute(
                    "INSERT OR REPLACE INTO context_cache(cache_key, revision, created_at, payload) VALUES (?1, ?2, ?3, ?4)",
                    params![cache_hash, rev.revision, now(), payload],
                );
            }
        }
    }

    mode.check(root)?;
    Ok(pack)
}

/// UI / legacy CLI struct wrapper around `build_context_pack` using real BPE token counts.
pub fn context(root: &Path, query: &str, max_tokens: usize) -> Result<ContextResult> {
    let db = database(root)?;
    let rev = index::last_change(&db)?.context("Index is not ready")?;
    let pack = build_context_pack(root, query, ContextLevel::L2, max_tokens, None, None, &[])?;
    let acf = format::render_context_acf(&pack);
    let estimated_tokens = budget::count_tokens(&acf);

    let mut hits = Vec::with_capacity(pack.items.len());
    for item in pack.items {
        let start = item.node.span.start_line.max(1);
        let end = item
            .node
            .span
            .end_line
            .max(start)
            .min(start.saturating_add(6));
        let mut h = make_hit(&db, item.node, item.match_source, start, end)?;
        h.score = item.score;
        hits.push(h);
    }

    Ok(ContextResult {
        query: query.into(),
        level: pack.level,
        max_tokens,
        estimated_tokens,
        acf,
        hits,
        revision: rev.revision,
        indexed_at: rev.indexed_at,
        stale: pack.stale,
        read_spans: pack.read_spans,
        compact_target: pack.compact_target,
    })
}

pub(crate) fn direct_edges_pub(
    db: &Connection,
    id: &str,
    incoming: bool,
    outgoing: bool,
    kinds: &[&str],
    confidence: Option<&str>,
    limit: usize,
) -> Result<Vec<Edge>> {
    direct_edges(db, id, incoming, outgoing, kinds, confidence, limit)
}

pub(crate) fn direct_edges(
    db: &Connection,
    id: &str,
    incoming: bool,
    outgoing: bool,
    kinds: &[&str],
    confidence: Option<&str>,
    limit: usize,
) -> Result<Vec<Edge>> {
    if kinds.is_empty() {
        return Ok(Vec::new());
    }
    let direction = match (incoming, outgoing) {
        (true, true) => "(target = ?1 OR source = ?1)",
        (true, false) => "target = ?1",
        (false, true) => "source = ?1",
        (false, false) => return Ok(Vec::new()),
    };
    let kinds = sql_kinds(kinds);
    let sql = format!(
        "SELECT data FROM edges WHERE {direction} AND kind IN ({kinds})
        AND (?2 IS NULL OR confidence = ?2)
        ORDER BY (confidence = 'inferred') ASC,
                 (evidence_path LIKE '%.test.%' OR evidence_path LIKE '%.spec.%' OR kind = 'test') ASC,
                 kind, source, target, rowid LIMIT ?3"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![id, confidence, limit], row_json)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn sql_kinds(kinds: &[&str]) -> String {
    kinds
        .iter()
        .map(|kind| format!("'{kind}'"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn graph(root: &Path, options: GraphOptions) -> Result<Graph> {
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    let kind = if options.kind.is_empty() {
        "architecture"
    } else {
        options.kind.as_str()
    };
    if !GRAPH_KINDS.contains(&kind) {
        bail!("Unknown graph kind {kind:?}");
    }
    let limit = options.limit.unwrap_or(160).clamp(1, 500);
    let depth = options.depth.unwrap_or(1).clamp(1, 4);
    let mut seeds = Vec::new();
    if let Some(center) = options.center.as_deref() {
        let node = resolve_node(&tx, center)?;
        if node.kind == "file" && matches!(kind, "calls" | "impact" | "tests" | "api" | "dataflow")
        {
            seeds.extend(nodes_in_file(&tx, &node.span.path, (limit / 3).min(30))?);
        }
        seeds.insert(0, node);
    } else if let Some(text) = options
        .query
        .as_deref()
        .filter(|query| !query.trim().is_empty())
    {
        seeds.extend(
            search_hybrid(&tx, Some(root), text, "all", limit.min(40), &[], false)?
                .into_iter()
                .map(|cand| cand.node),
        );
    } else {
        let kinds = sql_kinds(view_kinds(kind));
        let sql = match kind {
            "architecture" => "SELECT data FROM nodes WHERE kind = 'module' AND (?1 IS NULL OR language = ?1) ORDER BY path LIMIT ?2".into(),
            "files" => "SELECT data FROM nodes WHERE kind = 'file' AND (?1 IS NULL OR language = ?1) ORDER BY path LIMIT ?2".into(),
            _ => format!("SELECT nodes.data FROM nodes JOIN
                (SELECT source, COUNT(*) AS degree FROM edges WHERE kind IN ({kinds}) GROUP BY source) ranked
                ON ranked.source = nodes.id WHERE (?1 IS NULL OR language = ?1) ORDER BY degree DESC, path, id LIMIT ?2"),
        };
        let mut stmt = tx.prepare(&sql)?;
        seeds = stmt
            .query_map(params![options.language, limit.min(80)], row_json)?
            .collect::<rusqlite::Result<_>>()?;
    }
    let kinds = if kind == "architecture" && options.center.is_none() && options.query.is_none() {
        &["module_dependency"][..]
    } else {
        view_kinds(kind)
    };
    traverse(
        &tx,
        seeds,
        Traversal {
            kinds,
            incoming: true,
            outgoing: true,
            depth,
            limit,
            language: options.language.as_deref(),
            confidence: options.confidence.as_deref(),
            group: options.group.as_deref(),
        },
    )
}

struct Traversal<'a> {
    kinds: &'a [&'a str],
    incoming: bool,
    outgoing: bool,
    depth: usize,
    limit: usize,
    language: Option<&'a str>,
    confidence: Option<&'a str>,
    group: Option<&'a str>,
}

fn traverse(db: &Connection, seeds: Vec<Node>, options: Traversal<'_>) -> Result<Graph> {
    let mut graph = Graph::default();
    let mut visited = BTreeSet::new();
    let mut edge_ids = BTreeSet::new();
    let mut queue = VecDeque::new();
    for node in seeds {
        push_node(&mut graph, &mut visited, &mut queue, node, 0, &options);
    }
    let max_edges = options.limit.saturating_mul(6).max(16);
    while let Some((id, distance)) = queue.pop_front() {
        if distance >= options.depth {
            continue;
        }
        let edges = direct_edges(
            db,
            &id,
            options.incoming,
            options.outgoing,
            options.kinds,
            options.confidence,
            max_edges + 1,
        )?;
        for edge in edges {
            if graph.edges.len() >= max_edges {
                graph.truncated = true;
                break;
            }
            let other = if edge.source == id {
                &edge.target
            } else {
                &edge.source
            };
            if !visited.contains(other) {
                if graph.nodes.len() >= options.limit {
                    graph.truncated = true;
                    continue;
                }
                let Some(node) = node_by_id(db, other)? else {
                    continue;
                };
                if !push_node(
                    &mut graph,
                    &mut visited,
                    &mut queue,
                    node,
                    distance + 1,
                    &options,
                ) {
                    continue;
                }
            }
            let key = (
                edge.source.clone(),
                edge.target.clone(),
                edge.kind.clone(),
                edge.evidence.path.clone(),
                edge.evidence.start_line,
            );
            if edge_ids.insert(key) {
                graph.edges.push(edge);
            }
        }
    }
    let mut stmt =
        db.prepare_cached("SELECT data FROM unresolved WHERE source = ?1 ORDER BY rowid LIMIT ?2")?;
    for node in &graph.nodes {
        let left = 20usize.saturating_sub(graph.unresolved.len());
        if left == 0 {
            break;
        }
        let rows = stmt.query_map(params![node.id, left * 3], row_json::<Reference>)?;
        for row in rows {
            let reference = row?;
            if flow::is_meaningful_unresolved(&reference) {
                graph.unresolved.push(reference);
                if graph.unresolved.len() >= 20 {
                    break;
                }
            }
        }
    }
    Ok(graph)
}

fn push_node(
    graph: &mut Graph,
    visited: &mut BTreeSet<String>,
    queue: &mut VecDeque<(String, usize)>,
    mut node: Node,
    distance: usize,
    options: &Traversal<'_>,
) -> bool {
    if graph.nodes.len() >= options.limit {
        graph.truncated = true;
        return false;
    }
    if options
        .language
        .is_some_and(|language| !node.language.eq_ignore_ascii_case(language))
        || !visited.insert(node.id.clone())
    {
        return false;
    }
    let group = match options.group {
        Some("language") => Some(node.language.clone()),
        Some("directory") => Some(
            node.span
                .path
                .rsplit_once('/')
                .map_or(".", |(directory, _)| directory)
                .into(),
        ),
        Some("module") => Some(index::module_for(&node.span.path).into()),
        _ => None,
    };
    if let Some(group) = group {
        node.metadata.insert("group".into(), group);
    }
    queue.push_back((node.id.clone(), distance));
    graph.nodes.push(node);
    true
}

pub fn related(
    root: &Path,
    target: &str,
    relation: Relation,
    depth: usize,
    limit: usize,
) -> Result<Graph> {
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    let node = resolve_node(&tx, target)?;
    let limit = limit.clamp(1, 500);
    let mut seeds = vec![node.clone()];
    if node.kind == "file" && relation != Relation::Dependencies && limit > 2 {
        seeds.extend(nodes_in_file(&tx, &node.span.path, (limit / 3).min(30))?);
    }
    let (kinds, incoming, outgoing): (&[&str], _, _) = match relation {
        Relation::Dependencies => (
            &[
                "import",
                "dependency",
                "external_dependency",
                "module_dependency",
                "inherits",
                "asset",
            ],
            false,
            true,
        ),
        Relation::Callers => (&["call"], true, false),
        Relation::Callees => (&["call"], false, true),
        Relation::Flow => (
            &[
                "call",
                "route",
                "api_client",
                "dataflow",
                "database",
                "references",
            ],
            false,
            true,
        ),
        Relation::Impact => (view_kinds("impact"), true, false),
        Relation::Tests => (&["test"], true, true),
    };
    traverse(
        &tx,
        seeds,
        Traversal {
            kinds,
            incoming,
            outgoing,
            depth: depth.clamp(1, 4),
            limit,
            language: None,
            confidence: None,
            group: None,
        },
    )
}

pub fn inspect_flow(
    root: &Path,
    target: &str,
    depth: usize,
    limit: usize,
) -> Result<(u64, flow::FlowSlice)> {
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    let rev = index::last_change(&tx)?
        .context("Index is not ready")?
        .revision;
    let node = resolve_node(&tx, target)?;
    let slice = flow::trace_feature_flow(&tx, node, depth, limit)?;
    Ok((rev, slice))
}

/// Finds the weighted structural shortest path connecting `from_target` and `to_target`.
pub fn inspect_path(
    root: &Path,
    from_target: &str,
    to_target: &str,
    max_hops: usize,
) -> Result<(u64, Option<ShortestPath>)> {
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    let rev = index::last_change(&tx)?
        .context("Index is not ready")?
        .revision;
    let from_node = resolve_node(&tx, from_target)?;
    let to_node = resolve_node(&tx, to_target)?;
    let path = shortest_path_between(&tx, &from_node, &to_node, max_hops, &[])?;
    Ok((rev, path))
}

pub(crate) fn nodes_in_file_pub(db: &Connection, path: &str, limit: usize) -> Result<Vec<Node>> {
    nodes_in_file(db, path, limit)
}

pub(crate) fn nodes_in_file(db: &Connection, path: &str, limit: usize) -> Result<Vec<Node>> {
    graph_rows(
        db,
        "SELECT data FROM nodes WHERE path = ?1 AND kind NOT IN ('file','module') ORDER BY start_line, id LIMIT ?2",
        &[&path, &limit],
    )
}

pub fn changes(root: &Path, limit: usize) -> Result<Vec<Change>> {
    changes_from(&database(root)?, limit)
}

pub(crate) fn changes_from(db: &Connection, limit: usize) -> Result<Vec<Change>> {
    let mut stmt = db.prepare("SELECT data FROM revisions ORDER BY revision DESC LIMIT ?1")?;
    let rows = stmt.query_map([limit.clamp(1, 10_000)], row_json)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn metrics(root: &Path) -> Result<Value> {
    let db = database(root)?;
    let benchmark = std::fs::read(index_dir(root).join("metrics/benchmark.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    let agent_benchmark = std::fs::read(index_dir(root).join("metrics/agent_benchmark.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    let bytes = db.query_row("SELECT COALESCE(SUM(size), 0) FROM files", [], |row| {
        row.get::<_, u64>(0)
    })?;
    let vectors: usize = db.query_row("SELECT COUNT(*) FROM symbol_vectors", [], |r| r.get(0))?;
    let memories_count = memory::read_all_entries(root).ok().map(|m| m.len());
    Ok(json!({
        "latest": index::last_change(&db)?,
        "benchmark": benchmark,
        "agent_benchmark": agent_benchmark,
        "indexed_source_bytes": bytes,
        "estimated_full_source_tokens": bytes.div_ceil(4),
        "semantic_enabled": semantic::is_semantic_available(),
        "symbol_vectors": vectors,
        "memory_entries": memories_count,
        "agent_actual_tokens": agent_benchmark.as_ref().and_then(|b| b.get("summary"))
    }))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BenchmarkCase {
    pub query: String,
    pub expected_paths: Vec<String>,
    #[serde(default)]
    pub expected_symbols: Vec<String>,
}

fn savings_percent(baseline: usize, actual: usize) -> Option<f64> {
    (baseline != 0)
        .then(|| ((baseline as f64 - actual as f64) * 1000.0 / baseline as f64).round() / 10.0)
}

// Count the union of suggested source lines once per file, independently of ACF.
fn read_cost(db: &Connection, spans: &[Span]) -> Result<Option<usize>> {
    let mut ranges = BTreeMap::<&str, Vec<(u32, u32)>>::new();
    for span in spans {
        ranges
            .entry(&span.path)
            .or_default()
            .push((span.start_line, span.end_line));
    }
    let mut total = 0;
    for (path, mut windows) in ranges {
        let Some((_, text, _)) = stored_file(db, path)? else {
            return Ok(None);
        };
        windows.sort_unstable();
        let mut last = 0;
        let mut lines = Vec::new();
        let source: Vec<_> = text.lines().collect();
        for (start, end) in windows {
            let start = start.max(last + 1);
            if start <= end {
                let Some(slice) = source.get((start - 1) as usize..end as usize) else {
                    return Ok(None);
                };
                lines.extend_from_slice(slice);
                last = end;
            }
        }
        total += budget::count_tokens(&lines.join("\n"));
    }
    Ok(Some(total))
}

pub fn benchmark(root: &Path, cases: &[BenchmarkCase], budget_limit: usize) -> Result<Value> {
    if cases.is_empty() {
        bail!("At least one benchmark case is required");
    }
    let db = database(root)?;
    let project = overview(root)?;
    let has_rg = std::process::Command::new("rg")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    let mut results = Vec::new();
    let mut total_atlas_tokens = 0usize;
    let mut total_rg_tokens = 0usize;
    let mut total_atlas_hits = 0usize;
    let mut total_rg_hits = 0usize;
    let mut total_expected = 0usize;

    for case in cases {
        let started = Instant::now();
        let pack = build_context_pack(
            root,
            &case.query,
            ContextLevel::L2,
            budget_limit,
            None,
            None,
            &[],
        )?;
        let acf = format::render_context_acf(&pack);
        let atlas_tokens = budget::count_tokens(&acf);
        let atlas_ms = started.elapsed().as_micros() as f64 / 1000.0;
        let mut evidence: BTreeSet<_> = pack.read_spans.iter().map(|s| s.path.as_str()).collect();
        let mut ranked = Vec::new();
        for item in &pack.items {
            let path = item.node.span.path.as_str();
            evidence.insert(path);
            if !ranked.contains(&path) {
                ranked.push(path);
            }
        }
        let read_tokens = read_cost(&db, &pack.read_spans)?;

        let paths = pack
            .items
            .iter()
            .map(|item| item.node.span.path.as_str())
            .collect::<BTreeSet<_>>();
        let symbols = pack
            .items
            .iter()
            .map(|item| item.node.name.as_str())
            .collect::<BTreeSet<_>>();

        let started = Instant::now();
        let pattern = tokens(&case.query)
            .iter()
            .map(|word| regex::escape(word))
            .collect::<Vec<_>>()
            .join("|");
        let mut baseline = BTreeSet::new();
        let mut baseline_symbols = BTreeSet::new();
        let mut baseline_tokens = 0usize;

        if !pattern.is_empty() {
            let matcher = regex::RegexBuilder::new(&pattern)
                .case_insensitive(true)
                .build()?;
            let matched_paths: Vec<String> = if has_rg {
                let raw = std::process::Command::new("rg")
                    .current_dir(root)
                    .args([
                        "--files-with-matches",
                        "--sort",
                        "path",
                        "--no-require-git",
                        "-i",
                        "--",
                        &pattern,
                    ])
                    .output()?;
                if !matches!(raw.status.code(), Some(0 | 1)) {
                    bail!("ripgrep failed while measuring the baseline");
                }
                String::from_utf8_lossy(&raw.stdout)
                    .lines()
                    .map(|p| p.trim_start_matches("./").replace('\\', "/"))
                    .collect()
            } else {
                let mut f_stmt = db.prepare("SELECT path, text FROM files ORDER BY path")?;
                let rows = f_stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                let mut found_paths = Vec::new();
                for row in rows {
                    let (p, t) = row?;
                    if matcher.is_match(&t) {
                        found_paths.push(p);
                    }
                }
                found_paths
            };

            for path in matched_paths {
                let Some((_, text, _)) = stored_file(&db, &path)? else {
                    continue;
                };
                let excerpt = text
                    .lines()
                    .enumerate()
                    .find(|(_, line)| matcher.is_match(line))
                    .map(|(line, _)| {
                        let start = (line as u32).saturating_sub(4) + 1;
                        slice(&text, start, start + 18).0
                    })
                    .unwrap_or_default();
                let size = budget::count_tokens(&excerpt) + budget::count_tokens(&path) + 4;
                if baseline_tokens + size > budget_limit {
                    continue;
                }
                baseline_tokens += size;
                baseline.insert(path);
                for symbol in &case.expected_symbols {
                    if excerpt.contains(symbol) {
                        baseline_symbols.insert(symbol.as_str());
                    }
                }
            }
        }
        let baseline_ms = started.elapsed().as_micros() as f64 / 1000.0;
        let path_expected = case.expected_paths.len();
        let symbol_expected = case.expected_symbols.len();
        let atlas_path_hits = case
            .expected_paths
            .iter()
            .filter(|path| paths.contains(path.as_str()))
            .count();
        let rg_path_hits = case
            .expected_paths
            .iter()
            .filter(|path| baseline.contains(path.as_str()))
            .count();

        total_atlas_tokens += atlas_tokens;
        total_rg_tokens += baseline_tokens;
        total_atlas_hits += atlas_path_hits;
        total_rg_hits += rg_path_hits;
        total_expected += path_expected;

        results.push(json!({
            "query": case.query,
            "expected_paths": case.expected_paths,
            "expected_symbols": case.expected_symbols,
            "codeatlas": {
                "ranked_paths": ranked,
                "top_three_hits": case.expected_paths.iter().filter(|p| ranked.iter().take(3).any(|path| *path == p.as_str())).count(),
                "focus_or_read_hits": case.expected_paths.iter().filter(|p| evidence.contains(p.as_str())).count(),
                "read_spans": pack.read_spans,
                "read_bpe_tokens": read_tokens,
                "acf_hash": blake3::hash(acf.as_bytes()).to_hex().to_string(),
                "files": paths,
                "files_read": paths.len(),
                "estimated_context_tokens": atlas_tokens,
                "milliseconds": atlas_ms,
                "path_hits": atlas_path_hits,
                "symbol_hits": case.expected_symbols.iter().filter(|name| symbols.contains(name.as_str())).count()
            },
            "ripgrep": {
                "files": baseline,
                "files_read": baseline.len(),
                "estimated_context_tokens": baseline_tokens,
                "milliseconds": baseline_ms,
                "path_hits": rg_path_hits,
                "symbol_hits": baseline_symbols.len(),
            },
            "expected_path_count": path_expected,
            "expected_symbol_count": symbol_expected,
            "agent_task_success": null,
            "agent_actual_tokens": null
        }));
    }

    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "generated_at": now(),
        "case_set": blake3::hash(&serde_json::to_vec(cases)?).to_hex().to_string(),
        "baseline": if has_rg { "ripgrep" } else { "indexed regex" },
        "project": project.name,
        "revision": project.revision,
        "max_tokens": budget_limit,
        "semantic_enabled": semantic::is_semantic_available(),
        "tokenizer": "o200k_base (BPE)",
        "summary": {
            "atlas_path_recall": format!("{total_atlas_hits}/{total_expected}"),
            "rg_path_recall": format!("{total_rg_hits}/{total_expected}"),
            "total_atlas_bpe_tokens": total_atlas_tokens,
            "total_rg_bpe_tokens": total_rg_tokens,
            "retrieval_token_savings_pct": savings_percent(total_rg_tokens, total_atlas_tokens),
            "retrieval_tokens_saved": total_rg_tokens as i64 - total_atlas_tokens as i64,
        },
        "usage": metrics(root)?["estimated_full_source_tokens"],
        "cases": results
    }))
}

#[test]
fn retrieval_delta_preserves_losses_and_missing_base() {
    assert_eq!(savings_percent(1000, 800), Some(20.0));
    assert_eq!(savings_percent(1000, 1000), Some(0.0));
    assert_eq!(savings_percent(1000, 1200), Some(-20.0));
    assert_eq!(savings_percent(0, 1200), None);
}

pub(crate) fn graph_rows<T: serde::de::DeserializeOwned>(
    db: &Connection,
    sql: &str,
    args: &[&dyn ToSql],
) -> Result<Vec<T>> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map(args, row_json)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn all_nodes(db: &Connection) -> Result<Vec<Node>> {
    graph_rows(db, "SELECT data FROM nodes ORDER BY id", &[])
}

pub(crate) fn all_edges(db: &Connection) -> Result<Vec<Edge>> {
    graph_rows(
        db,
        "SELECT data FROM edges ORDER BY kind, source, target, rowid",
        &[],
    )
}

fn is_oop_container_at_header(cand: &RankedCandidate) -> bool {
    matches!(
        cand.node.kind.as_str(),
        "class" | "struct" | "interface" | "impl"
    ) && cand
        .node
        .span
        .end_line
        .saturating_sub(cand.node.span.start_line)
        >= 12
        && cand.evidence_line <= cand.node.span.start_line.saturating_add(3)
}

fn resolve_oop_container_method(
    db: &Connection,
    container: &Node,
    peers: &[RankedCandidate],
    query_words: &[String],
    scope_paths: &[String],
) -> Result<Option<Node>> {
    let qual_prefix = format!("{}.%", escape_like(&container.name));
    let mut stmt = db.prepare_cached(
        r"SELECT data FROM nodes
          WHERE kind IN ('method', 'function')
            AND (
                (path = ?1 AND start_line >= ?2 AND end_line <= ?3)
                OR qualified_name LIKE ?4 ESCAPE '\'
            )
          ORDER BY (path = ?1) DESC, start_line LIMIT 32",
    )?;
    let rows = stmt.query_map(
        params![
            container.span.path,
            container.span.start_line,
            container.span.end_line,
            qual_prefix
        ],
        row_json::<Node>,
    )?;
    let container_is_test = is_test_node(container);
    let mut members = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        let m = row?;
        if !path_in_scope(&m.span.path, scope_paths)
            || (!container_is_test && is_test_node(&m))
            || !seen.insert(m.id.clone())
        {
            continue;
        }
        members.push(m);
    }
    if members.is_empty() {
        return Ok(None);
    }

    let container_tokens: BTreeSet<String> = tokens(&container.name).into_iter().collect();
    let specific_words: Vec<String> = query_words
        .iter()
        .filter(|w| !container_tokens.contains(*w))
        .cloned()
        .collect();
    let peer_ids: BTreeSet<&str> = peers
        .iter()
        .filter(|p| p.node.id != container.id)
        .map(|p| p.node.id.as_str())
        .collect();
    let peer_paths: BTreeSet<&str> = peers
        .iter()
        .filter(|p| p.node.id != container.id && p.node.span.path != container.span.path)
        .map(|p| p.node.span.path.as_str())
        .collect();
    let peer_type_prefixes: Vec<String> = peers
        .iter()
        .filter(|p| p.node.id != container.id)
        .map(|p| format!("{}.", p.node.name))
        .collect();

    let mut best: Option<(i32, Node)> = None;
    for m in members {
        let lower_name = m.name.to_ascii_lowercase();
        let is_boilerplate = m.name == container.name
            || matches!(
                lower_name.as_str(),
                "new" | "init" | "__init__" | "constructor" | "tostring" | "hashcode" | "equals"
            );
        let mut sc = if is_boilerplate { -22 } else { 4 };
        if m.span.end_line > m.span.start_line.saturating_add(2) {
            sc += 8;
        }
        if m.metadata.contains_key("exported") {
            sc += 6;
        }
        let word_hits = search::lexical_overlap(&m.name, &specific_words) as i32;
        sc += word_hits * 34;

        let edges = direct_edges(
            db,
            &m.id,
            true,
            true,
            &["call", "database", "api_client", "route"],
            None,
            24,
        )?;
        sc += (edges.len().min(8) as i32) * 5;
        let mut connects_to_peer = false;
        for e in &edges {
            let other_id = if e.source == m.id {
                &e.target
            } else {
                &e.source
            };
            if peer_ids.contains(other_id.as_str()) {
                connects_to_peer = true;
                break;
            }
            if let Some(other) = node_by_id(db, other_id)? {
                if peer_paths.contains(other.span.path.as_str())
                    || other
                        .metadata
                        .get("qualified_name")
                        .is_some_and(|q| peer_type_prefixes.iter().any(|pref| q.starts_with(pref)))
                {
                    connects_to_peer = true;
                    break;
                }
            }
        }
        if connects_to_peer {
            sc += 90;
        }
        if best.as_ref().is_none_or(|(b_sc, _)| sc > *b_sc) {
            best = Some((sc, m));
        }
    }
    Ok(best.map(|(_, node)| node))
}
