use crate::{
    budget::{self, ContextLevel, SpanDeduplicator},
    database, delta, flow, format, index, index_dir, memory, now, project_name, semantic,
    source_path, Change, Config,
};
use anyhow::{bail, Context, Result};
use atlas_contract::{Confidence, Edge, Graph, Node, Reference, Span, GRAPH_KINDS};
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextItem {
    pub node: Node,
    pub score: f64,
    pub match_source: String,
    pub relations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_slice: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContextPack {
    pub project: String,
    pub revision: u64,
    pub level: String,
    pub max_tokens: usize,
    pub used_tokens: usize,
    pub stale: bool,
    pub small_repo_complete: bool,
    pub languages: BTreeMap<String, usize>,
    pub entry_points: Vec<String>,
    pub modules: Vec<String>,
    pub conventions: Vec<String>,
    #[serde(skip)]
    pub memories: Vec<memory::MemoryHit>,
    pub auto_delta: Option<delta::DeltaReport>,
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

fn row_json<T: serde::de::DeserializeOwned>(row: &rusqlite::Row<'_>) -> rusqlite::Result<T> {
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

fn node_by_id(db: &Connection, id: &str) -> Result<Option<Node>> {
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
    let db = database(root)?;
    let tx = db.unchecked_transaction()?;
    let hits = search_hybrid(&tx, Some(root), query, mode, limit.clamp(1, 60), &[])?;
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
    Ok(out)
}

pub(crate) fn searchable(text: &str) -> String {
    let mut split = String::with_capacity(text.len());
    let mut previous_lower = false;
    for current in text.chars() {
        if matches!(current, '_' | '/' | '.' | ':' | '-') {
            split.push(' ');
            previous_lower = false;
            continue;
        }
        if current.is_uppercase() && previous_lower {
            split.push(' ');
        }
        split.push(current);
        previous_lower = current.is_lowercase() || current.is_ascii_digit();
    }
    if split.len() == text.len() {
        split
    } else {
        format!("{text} {split}")
    }
}

fn tokens(text: &str) -> Vec<String> {
    const STOP_WORDS: &[&str] = &[
        "the",
        "where",
        "what",
        "which",
        "when",
        "why",
        "how",
        "from",
        "into",
        "with",
        "that",
        "this",
        "for",
        "and",
        "find",
        "show",
        "fix",
        "bug",
        "error",
        "issue",
        "all",
        "every",
        "reads",
        "writes",
        "checks",
        "incl",
        "including",
        "through",
        "places",
        "place",
        "files",
        "lines",
        "plan",
        "used",
        "using",
        "check",
        "write",
        "read",
        "get",
        "set",
        "update",
        "как",
        "где",
        "что",
        "при",
        "почему",
        "когда",
        "или",
        "для",
        "найди",
        "исправь",
        "ошибка",
        "ошибку",
        "проблема",
        "про",
        "это",
        "все",
        "его",
    ];
    let mut output = Vec::new();
    for part in searchable(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|v| !v.is_empty())
    {
        let lower = part.to_lowercase();
        if STOP_WORDS.contains(&lower.as_str()) {
            continue;
        }
        add_token(&mut output, &lower);
    }
    output.truncate(20);
    output
}

fn add_token(tokens: &mut Vec<String>, token: &str) {
    if token.chars().count() >= 2 && !tokens.iter().any(|stored| stored == token) {
        tokens.push(token.to_owned());
    }
}

#[derive(Clone)]
struct RankedCandidate {
    node: Node,
    score: f64,
    reason: String,
    evidence_line: u32,
}

fn path_in_scope(path: &str, scopes: &[String]) -> bool {
    if scopes.is_empty() {
        return true;
    }
    scopes.iter().any(|pattern| {
        let clean = pattern
            .trim()
            .replace('\\', "/")
            .trim_end_matches("/**")
            .trim_end_matches("/*")
            .trim_end_matches('/')
            .to_string();
        clean.is_empty()
            || path == clean
            || path.starts_with(&format!("{clean}/"))
            || path.contains(&clean)
    })
}

/// 5-Signal Reciprocal Rank Fusion (RRF) Hybrid Search:
/// 1) Indexed Exact & Prefix Symbol Match
/// 2) AST-Aware FTS5 BM25 Search
/// 3) Local Multilingual ONNX INT8 Embedding Similarity (`multilingual-e5-small`)
/// 4) 1-Hop Graph Neighbor Propagation
/// 5) Persistent Project Memory Anchor Boost
fn search_hybrid(
    db: &Connection,
    root_opt: Option<&Path>,
    query: &str,
    mode: &str,
    limit: usize,
    scope_paths: &[String],
) -> Result<Vec<RankedCandidate>> {
    let normalized = query.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    let words = tokens(&normalized);
    let lower = normalized.to_lowercase();
    let rrf_k = 30.0f64;

    let mut node_cache: BTreeMap<String, Node> = BTreeMap::new();
    let mut rrf_scores: BTreeMap<String, f64> = BTreeMap::new();
    let mut sources: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let mut line_hints: BTreeMap<String, u32> = BTreeMap::new();

    let symbol_only = mode.eq_ignore_ascii_case("symbol");
    let semantic_only = mode.eq_ignore_ascii_case("semantic");
    let test_requested = words
        .iter()
        .any(|w| matches!(w.as_str(), "test" | "tests" | "spec" | "тест" | "тесты"));

    // --- Signal 1: Indexed Exact & Prefix Symbol / Path Lookup (Zero Full-Table Scan!) ---
    if !semantic_only {
        let prefix_pattern = format!("{}%", escape_like(&normalized));
        let mut exact_stmt = db.prepare_cached(
            r"SELECT data FROM nodes
              WHERE id = ?1
                 OR name = ?1 COLLATE NOCASE
                 OR qualified_name = ?1 COLLATE NOCASE
                 OR path = ?1 COLLATE NOCASE
                 OR name LIKE ?2 ESCAPE '\'
              ORDER BY (id = ?1) DESC,
                       (name = ?1 COLLATE NOCASE) DESC,
                       (qualified_name = ?1 COLLATE NOCASE) DESC,
                       (path = ?1 COLLATE NOCASE) DESC,
                       (kind = 'file') ASC,
                       length(name), id
              LIMIT ?3",
        )?;
        let exact_nodes = exact_stmt
            .query_map(
                params![normalized, prefix_pattern, limit * 2],
                row_json::<Node>,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        for (rank, node) in exact_nodes.into_iter().enumerate() {
            if !path_in_scope(&node.span.path, scope_paths) {
                continue;
            }
            if symbol_only && matches!(node.kind.as_str(), "file" | "module") {
                continue;
            }
            let is_exact = [
                node.id.as_str(),
                node.name.as_str(),
                node.span.path.as_str(),
            ]
            .iter()
            .any(|v| v.eq_ignore_ascii_case(&lower));
            let t_mult = if !is_exact
                && !test_requested
                && (node.kind == "test" || frameworks_like_test(&node.span.path))
            {
                0.35
            } else {
                1.0
            };
            let weight = if is_exact { 2.4 } else { 1.35 * t_mult };
            *rrf_scores.entry(node.id.clone()).or_default() += weight / (rrf_k + rank as f64 + 1.0);
            sources
                .entry(node.id.clone())
                .or_default()
                .insert(if is_exact { "exact" } else { "symbol" });
            line_hints
                .entry(node.id.clone())
                .or_insert(node.span.start_line);
            node_cache.insert(node.id.clone(), node);
        }

        // Per-word indexed symbol lookup
        let mut word_stmt = db.prepare_cached(
            r"SELECT data FROM nodes
              WHERE (name = ?1 COLLATE NOCASE OR name LIKE ?2 ESCAPE '\')
                AND kind NOT IN ('file','module')
              ORDER BY (name = ?1 COLLATE NOCASE) DESC, (kind = 'test') ASC, length(name), path LIMIT 10",
        )?;
        for word in words.iter().take(8) {
            if word.chars().count() < 3 {
                continue;
            }
            let wp = format!("{}%", escape_like(word));
            let rows = word_stmt.query_map(params![word, wp], row_json::<Node>)?;
            for (rank, row) in rows.enumerate() {
                let node = row?;
                if !path_in_scope(&node.span.path, scope_paths) {
                    continue;
                }
                let t_mult = if !test_requested
                    && (node.kind == "test" || frameworks_like_test(&node.span.path))
                {
                    0.28
                } else {
                    1.0
                };
                *rrf_scores.entry(node.id.clone()).or_default() +=
                    (0.95 * t_mult) / (rrf_k + rank as f64 + 2.0);
                sources.entry(node.id.clone()).or_default().insert("symbol");
                line_hints
                    .entry(node.id.clone())
                    .or_insert(node.span.start_line);
                node_cache.insert(node.id.clone(), node);
            }
        }
    }

    // --- Signal 2: AST-Aware FTS5 BM25 Search ---
    if !semantic_only && !symbol_only && !words.is_empty() {
        // Try strict AND match first for high precision; supplement with OR only if sparse
        let and_query = words
            .iter()
            .take(6)
            .map(|w| format!("\"{w}\"*"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let or_query = words
            .iter()
            .take(10)
            .map(|w| format!("\"{w}\"*"))
            .collect::<Vec<_>>()
            .join(" OR ");

        let mut fts_stmt = db.prepare_cached(
            "SELECT node_id, path, line, bm25(text_search, 0, 0, 0, 5.0, 3.0, 1.0), body
             FROM text_search WHERE text_search MATCH ?1 ORDER BY 4 ASC LIMIT ?2",
        )?;
        let mut span_lookup = db.prepare_cached(
            "SELECT data FROM nodes
             WHERE path = ?1 AND (kind = 'file' OR (start_line <= ?2 AND end_line >= ?2))
             ORDER BY (kind = 'file') ASC, (end_line - start_line) ASC LIMIT 1",
        )?;

        let mut fts_rows = Vec::new();
        if words.len() > 1 {
            if let Ok(rows) = fts_stmt.query_map(params![and_query, limit * 3], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            }) {
                for r in rows.flatten() {
                    fts_rows.push((r, 1.35f64));
                }
            }
        }
        if fts_rows.len() < limit {
            if let Ok(rows) = fts_stmt.query_map(params![or_query, limit * 4], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            }) {
                for r in rows.flatten() {
                    fts_rows.push((r, 0.85f64));
                }
            }
        }

        let test_requested = words
            .iter()
            .any(|w| matches!(w.as_str(), "test" | "tests" | "spec" | "тест" | "тесты"));
        let docs_requested = words.iter().any(|w| {
            matches!(
                w.as_str(),
                "readme" | "doc" | "docs" | "markdown" | "changelog" | "план" | "документация"
            )
        });

        for (rank, ((nid, path, start_line, _bm25, body), mult)) in fts_rows.into_iter().enumerate()
        {
            if !path_in_scope(&path, scope_paths) {
                continue;
            }
            let best_offset = body
                .lines()
                .enumerate()
                .max_by_key(|(_, line)| count_terms(line, &words))
                .filter(|(_, line)| count_terms(line, &words) > 0)
                .map_or(0u32, |(idx, _)| idx as u32);
            let target_line = start_line + best_offset;

            let node_opt = if !nid.starts_with("file:") {
                if let Some(cached) = node_cache.get(&nid) {
                    Some(cached.clone())
                } else {
                    node_by_id(db, &nid)?
                }
            } else {
                span_lookup
                    .query_row(params![path, target_line], row_json::<Node>)
                    .optional()?
            };
            let Some(node) = node_opt else {
                continue;
            };
            let is_test = frameworks_like_test(&path);
            let test_factor = if is_test && !test_requested {
                0.65
            } else if is_test && test_requested {
                1.35
            } else {
                1.0
            };
            let doc_factor = if is_prose_or_doc_path(&path, &node.language) && !docs_requested {
                0.22
            } else {
                1.0
            };
            let path_overlap = count_terms(&searchable(&path), &words) as f64 * 0.12;
            let contrib = (mult * test_factor * doc_factor + path_overlap * doc_factor)
                / (rrf_k + rank as f64 + 1.0);
            *rrf_scores.entry(node.id.clone()).or_default() += contrib;
            sources.entry(node.id.clone()).or_default().insert("bm25");
            line_hints.entry(node.id.clone()).or_insert(target_line);
            node_cache.insert(node.id.clone(), node);
        }
    }

    // --- Signal 3: Bundled Local Multilingual ONNX Semantic Search ---
    // Guard against E5 anisotropic baseline (~0.71-0.77 on unrelated strings):
    // single-token identifier lookups require high similarity (0.84+) unless `mode == "semantic"`,
    // while cross-lingual / non-ASCII natural-language queries rely on ONNX as primary code signal!
    let has_non_ascii = !normalized.is_ascii();
    let looks_like_identifier_lookup = !semantic_only
        && !has_non_ascii
        && !normalized.contains(char::is_whitespace)
        && (normalized.contains('_')
            || normalized.contains("::")
            || normalized.contains('/')
            || normalized.chars().all(|c| c.is_ascii_alphanumeric()));
    let min_sem_sim = if semantic_only {
        0.74
    } else if looks_like_identifier_lookup {
        0.845
    } else if has_non_ascii {
        0.755
    } else {
        0.78
    };

    if (!symbol_only || semantic_only) && (!looks_like_identifier_lookup || rrf_scores.is_empty()) {
        if let Ok(sem_hits) = semantic::search_symbol_vectors(db, &normalized, limit * 2 + 12) {
            let top_sim = sem_hits.first().map_or(0.0, |(_, s)| *s);
            let spread = if has_non_ascii { 0.075 } else { 0.06 };
            for (rank, (nid, sim)) in sem_hits.into_iter().enumerate() {
                if sim < min_sem_sim || sim < top_sim - spread {
                    continue;
                }
                let node = if let Some(cached) = node_cache.get(&nid) {
                    cached.clone()
                } else {
                    let Some(loaded) = node_by_id(db, &nid)? else {
                        continue;
                    };
                    loaded
                };
                if !path_in_scope(&node.span.path, scope_paths) {
                    continue;
                }
                let base_mult = if has_non_ascii { 2.25 } else { 1.45 };
                let sem_weight = base_mult * ((sim - 0.70).max(0.05) * 5.5).min(1.65);
                *rrf_scores.entry(node.id.clone()).or_default() +=
                    sem_weight / (rrf_k + rank as f64 + 1.0);
                sources.entry(node.id.clone()).or_default().insert("sem");
                line_hints
                    .entry(node.id.clone())
                    .or_insert(node.span.start_line);
                node_cache.insert(node.id.clone(), node);
            }
        }
    }

    // --- Signal 4: 1-Hop Graph Collaborator Boost ---
    if !rrf_scores.is_empty() && !symbol_only {
        let mut top_seeds: Vec<(String, f64)> =
            rrf_scores.iter().map(|(k, v)| (k.clone(), *v)).collect();
        top_seeds.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (seed_id, seed_score) in top_seeds.into_iter().take(5) {
            let edges = direct_edges(
                db,
                &seed_id,
                true,
                true,
                &["call", "route", "api_client", "dataflow", "database"],
                None,
                8,
            )?;
            for edge in edges {
                if edge.confidence == Confidence::Inferred && edge.kind == "references" {
                    continue;
                }
                let neighbor_id = if edge.source == seed_id {
                    &edge.target
                } else {
                    &edge.source
                };
                let neighbor = if let Some(cached) = node_cache.get(neighbor_id) {
                    cached.clone()
                } else {
                    let Some(loaded) = node_by_id(db, neighbor_id)? else {
                        continue;
                    };
                    loaded
                };
                if matches!(neighbor.kind.as_str(), "file" | "module")
                    || !path_in_scope(&neighbor.span.path, scope_paths)
                {
                    continue;
                }
                *rrf_scores.entry(neighbor.id.clone()).or_default() += seed_score * 0.22;
                sources
                    .entry(neighbor.id.clone())
                    .or_default()
                    .insert("graph");
                line_hints
                    .entry(neighbor.id.clone())
                    .or_insert(neighbor.span.start_line);
                node_cache.insert(neighbor.id.clone(), neighbor);
            }
        }
    }

    // --- Signal 5: Project Memory Anchor Boost ---
    if let Some(root) = root_opt {
        if let Ok(mem_hits) = memory::search_memory(root, Some(db), &normalized, &[], 4) {
            for mh in mem_hits {
                if mh.stale_anchors.is_empty() {
                    for anchor in &mh.entry.anchors {
                        if let Some(score) = rrf_scores.get_mut(&anchor.target) {
                            *score += 0.012;
                            sources
                                .entry(anchor.target.clone())
                                .or_default()
                                .insert("mem");
                        }
                    }
                }
            }
        }
    }

    // Normalize top score to [0.0 .. 1.0] scale for clean display & relevance cutoff
    let max_raw = rrf_scores
        .values()
        .copied()
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let mut ranked: Vec<(f64, RankedCandidate)> = rrf_scores
        .into_iter()
        .filter_map(|(id, raw)| {
            let node = node_cache.remove(&id)?;
            let norm_score = (raw / max_raw).clamp(0.0, 1.0);
            let tags: Vec<&str> = sources
                .get(&id)
                .map(|set| set.iter().copied().collect())
                .unwrap_or_default();
            let line = line_hints.get(&id).copied().unwrap_or(node.span.start_line);
            Some((
                norm_score,
                RankedCandidate {
                    node,
                    score: norm_score,
                    reason: tags.join("+"),
                    evidence_line: line,
                },
            ))
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then(a.1.node.span.path.cmp(&b.1.node.span.path))
            .then(a.1.evidence_line.cmp(&b.1.evidence_line))
    });

    let filtered = budget::apply_relevance_cutoff(
        ranked,
        0.44,
        2,
        limit,
        |c| c.node.id.as_str(),
        |c| c.node.span.path.as_str(),
    );
    Ok(filtered.into_iter().map(|(_, c)| c).collect())
}

fn frameworks_like_test(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains(".test.")
        || lower.contains(".spec.")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.ends_with("_test.py")
        || lower.starts_with("test_")
}

fn is_prose_or_doc_path(path: &str, language: &str) -> bool {
    if matches!(language, "Markdown" | "Text") {
        return true;
    }
    let lower = path.to_lowercase();
    lower.starts_with("docs/")
        || lower.starts_with("doc/")
        || lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.contains("/архив/")
}

fn count_terms(text: &str, words: &[String]) -> usize {
    let text = text.to_lowercase();
    words
        .iter()
        .filter(|word| text.contains(word.as_str()))
        .count()
}

fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn stored_file(db: &Connection, path: &str) -> Result<Option<(String, String, String)>> {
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

fn slice(text: &str, start: u32, end: u32) -> (String, u32) {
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

fn is_stale(root: &Path, path: &str, hash: &str) -> bool {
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

/// Primary v0.2+ progressive context builder supporting L0..L4, real BPE token budgeting,
/// session-aware auto-deltas, persistent project memory, and context caching.
pub fn build_context_pack(
    root: &Path,
    query: &str,
    level: ContextLevel,
    max_tokens: usize,
    session_id: Option<&str>,
    since_rev: Option<u64>,
    scope_paths: &[String],
) -> Result<ContextPack> {
    let db = database(root)?;
    let rev = index::last_change(&db)?.context("Index is not ready")?;
    let max_tokens = max_tokens.clamp(120, 100_000);

    // Check SQLite query cache when session-specific state isn't requested
    let use_cache = session_id.is_none_or(|s| s.trim().is_empty()) && since_rev.is_none();
    let cache_key = format!(
        "{}:{}:{}:{}:{}",
        rev.revision,
        level.as_str(),
        max_tokens,
        query.trim(),
        scope_paths.join(",")
    );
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
                cached_pack.memories =
                    memory::search_memory(root, Some(&db), query, &[], 3).unwrap_or_default();
                return Ok(cached_pack);
            }
        }
    }

    let conventions = memory::read_conventions(root)
        .map(|c| c.rules)
        .unwrap_or_default();

    // Auto-delta if session previously observed an older revision
    let auto_delta = if since_rev.is_some()
        || session_id
            .filter(|s| !s.trim().is_empty())
            .and_then(|sid| delta::get_session(root, sid).ok().flatten())
            .is_some()
    {
        delta::compute_delta(root, since_rev, session_id)
            .ok()
            .filter(|d| d.session_verified && !d.up_to_date)
    } else {
        None
    };

    if level == ContextLevel::L0 {
        let ov = overview_from(root, &db)?;
        let mut ep_stmt = db.prepare(
            "SELECT name, path, start_line FROM nodes
             WHERE kind IN ('route', 'api_route', 'entry_point') ORDER BY path, start_line LIMIT 15",
        )?;
        let entry_points = ep_stmt
            .query_map([], |r| {
                Ok(format!(
                    "{} ({}:{})",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let memories = memory::search_memory(root, Some(&db), query, &[], 3).unwrap_or_default();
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
            modules: ov.modules,
            conventions,
            memories,
            auto_delta,
            items: Vec::new(),
        };
        pack.used_tokens = budget::count_tokens(&format::render_context_acf(&pack));
        if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            let _ = delta::record_session_watermark(root, sid, sid, rev.revision, &[]);
        }
        return Ok(pack);
    }

    // Small-repo fast path vs full hybrid search
    let small_repo = rev.files > 0 && rev.files <= 10 && query.trim().is_empty();
    let candidates = if small_repo {
        let mut stmt = db.prepare(
            "SELECT data FROM nodes WHERE kind NOT IN ('module', 'external_dependency')
             ORDER BY path, start_line LIMIT 24",
        )?;
        let nodes = stmt
            .query_map([], row_json::<Node>)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        nodes
            .into_iter()
            .map(|n| RankedCandidate {
                evidence_line: n.span.start_line,
                node: n,
                score: 1.0,
                reason: "repo_map".into(),
            })
            .collect()
    } else {
        let top_k = match level {
            ContextLevel::L1 | ContextLevel::L2 => 9,
            ContextLevel::L3 => 12,
            ContextLevel::L4 => 18,
            ContextLevel::L0 => 0,
        };
        search_hybrid(&db, Some(root), query, "all", top_k, scope_paths)?
    };

    let anchor_keys: Vec<String> = candidates
        .iter()
        .flat_map(|c| [c.node.id.clone(), c.node.span.path.clone()])
        .collect();
    let memories =
        memory::search_memory(root, Some(&db), query, &anchor_keys, 3).unwrap_or_default();

    let mut pack = ContextPack {
        project: project_name(root),
        revision: rev.revision,
        level: level.as_str().into(),
        max_tokens,
        used_tokens: 0,
        stale: false,
        small_repo_complete: small_repo,
        languages: BTreeMap::new(),
        entry_points: Vec::new(),
        modules: Vec::new(),
        conventions,
        memories,
        auto_delta,
        items: Vec::new(),
    };

    let mut used = budget::count_tokens(&format::render_context_acf(&pack));
    let mut span_dedup = SpanDeduplicator::default();
    let mut stale_by_path: BTreeMap<String, bool> = BTreeMap::new();
    let mut delivered_ids = Vec::new();

    for cand in candidates {
        let path = cand.node.span.path.clone();
        let file_stale = if let Some(&s) = stale_by_path.get(&path) {
            s
        } else {
            let s =
                stored_file(&db, &path)?.is_some_and(|(_, _, hash)| is_stale(root, &path, &hash));
            stale_by_path.insert(path.clone(), s);
            s
        };

        let mut relations = Vec::new();
        if level.includes_graph() {
            let edges = direct_edges(
                &db,
                &cand.node.id,
                true,
                true,
                &[
                    "call",
                    "route",
                    "api_client",
                    "database",
                    "dataflow",
                    "test",
                ],
                None,
                6,
            )?;
            for edge in edges {
                let incoming = edge.target == cand.node.id;
                let other_id = if incoming { &edge.source } else { &edge.target };
                let Some(other) = node_by_id(&db, other_id)? else {
                    continue;
                };
                if matches!(other.kind.as_str(), "file" | "module") {
                    continue;
                }
                let conf = match edge.confidence {
                    Confidence::Explicit => "explicit",
                    Confidence::Resolved => "resolved",
                    Confidence::Inferred => "?inferred",
                };
                if edge.kind == "test" {
                    relations.push(format!(
                        "~ test {}:{} {} [{conf}]",
                        other.span.path, other.span.start_line, other.name
                    ));
                } else if incoming {
                    relations.push(format!(
                        "<- {} {}:{} {} [{conf}]",
                        edge.kind, other.span.path, edge.evidence.start_line, other.name
                    ));
                } else {
                    relations.push(format!(
                        "-> {} {}:{} {} [{conf}]",
                        edge.kind, other.span.path, other.span.start_line, other.name
                    ));
                }
            }
        }

        let mut code_slice = None;
        if level.includes_code() {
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

        let item = ContextItem {
            node: cand.node,
            score: cand.score,
            match_source: cand.reason,
            relations,
            code_slice,
        };

        // Incremental O(1) BPE cost check per item!
        let sig = item
            .node
            .metadata
            .get("signature")
            .map_or(item.node.name.as_str(), String::as_str);
        let item_repr = format!(
            "{}:{}-{} {} {}\n{}\n{}",
            path,
            item.node.span.start_line,
            item.node.span.end_line,
            sig,
            item.relations.join("\n"),
            item.node.metadata.get("doc").map_or("", String::as_str),
            item.code_slice.as_deref().unwrap_or("")
        );
        let item_tokens = budget::count_tokens(&item_repr) + 8;
        if !pack.items.is_empty() && used + item_tokens > max_tokens {
            // Try dropping inline code_slice if at L3 before skipping item altogether
            if item.code_slice.is_some() {
                let slim_tokens = budget::count_tokens(sig) + 18;
                if used + slim_tokens <= max_tokens {
                    let mut slim = item;
                    slim.code_slice = None;
                    pack.stale |= file_stale;
                    delivered_ids.push(slim.node.id.clone());
                    pack.items.push(slim);
                }
            }
            break;
        }
        if pack.items.is_empty() && used + item_tokens > max_tokens {
            bail!(
                "Token budget ({max_tokens}) is too small for the first match (~{} tokens)",
                used + item_tokens
            );
        }
        used += item_tokens;
        pack.stale |= file_stale;
        delivered_ids.push(item.node.id.clone());
        pack.items.push(item);
    }

    pack.used_tokens = budget::count_tokens(&format::render_context_acf(&pack));

    if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
        let _ = delta::record_session_watermark(root, sid, sid, rev.revision, &delivered_ids);
    } else if use_cache && !pack.stale {
        if let Ok(rw_db) = Connection::open(index_dir(root).join("index.db")) {
            if let Ok(payload) = serde_json::to_string(&pack) {
                let _ = rw_db.execute(
                    "INSERT OR REPLACE INTO context_cache(cache_key, revision, created_at, payload) VALUES (?1, ?2, ?3, ?4)",
                    params![cache_hash, rev.revision, now(), payload],
                );
            }
        }
    }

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

fn direct_edges(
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
            search_hybrid(&tx, Some(root), text, "all", limit.min(40), &[])?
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
    // Filter out noisy stdlib unresolved references (`console.log`, `map`, `unwrap`, etc.)
    // and cap at 20 meaningful unresolved calls so graph responses stay compact!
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

pub(crate) fn nodes_in_file_pub(db: &Connection, path: &str, limit: usize) -> Result<Vec<Node>> {
    nodes_in_file(db, path, limit)
}

fn nodes_in_file(db: &Connection, path: &str, limit: usize) -> Result<Vec<Node>> {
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
    let memories_count = memory::read_all_entries(root).map_or(0, |m| m.len());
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

#[derive(Clone, Debug, Deserialize)]
pub struct BenchmarkCase {
    pub query: String,
    pub expected_paths: Vec<String>,
    #[serde(default)]
    pub expected_symbols: Vec<String>,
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
        .is_ok();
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
                String::from_utf8_lossy(&raw.stdout)
                    .lines()
                    .map(|p| p.trim_start_matches("./").replace('\\', "/"))
                    .collect()
            } else {
                // Built-in regex baseline over indexed files when ripgrep binary is not on PATH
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

    let token_savings_pct = if total_rg_tokens > 0 && total_atlas_tokens < total_rg_tokens {
        ((total_rg_tokens - total_atlas_tokens) as f64 / total_rg_tokens as f64) * 100.0
    } else {
        0.0
    };

    Ok(json!({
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
            "retrieval_token_savings_pct": (token_savings_pct * 10.0).round() / 10.0,
        },
        "usage": metrics(root)?["estimated_full_source_tokens"],
        "cases": results
    }))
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
