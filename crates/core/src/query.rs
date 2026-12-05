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
    pub conventions: Vec<String>,
    #[serde(skip)]
    pub memories: Vec<memory::MemoryHit>,
    pub auto_delta: Option<delta::DeltaReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain_files: Vec<(String, String)>,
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
        "проходит",
        "проверить",
        "проверяется",
        "меняется",
        "чем",
        "через",
        "идёт",
        "идет",
        "работает",
        "после",
        "перед",
        "между",
        "цепочка",
        "цепочку",
        "does",
        "work",
        "works",
        "flow",
        "trace",
        "chain",
        "pipeline",
        "verify",
        "tested",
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

/// Algorithmic morphological stemmer for FTS5 prefix queries: strips standard Russian/Cyrillic
/// inflection suffixes while preserving root stems (`бронирования` -> `бронирован`, `сотрудником` -> `сотрудник`,
/// `заявке` -> `заявк`, `отмена` -> `отмен`, `базы` -> `баз`), leaving ASCII/code identifiers intact.
fn fts_stem(word: &str) -> String {
    let has_cyrillic = word.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    if !has_cyrillic {
        return word.to_string();
    }
    let char_len = word.chars().count();
    if char_len < 4 {
        return word.to_string();
    }
    const SUFFIXES: &[&str] = &[
        "ами", "ями", "ого", "его", "ому", "ему", "иях", "иям", "ием", "ией", "ию", "ия", "ие",
        "ий", "ом", "ем", "ам", "ям", "ах", "ях", "ой", "ей", "ую", "юю", "ов", "ев", "а", "я",
        "у", "ю", "е", "ы", "и", "о",
    ];
    let min_root = if char_len == 4 { 3 } else { 4 };
    for suf in SUFFIXES {
        if let Some(stripped) = word.strip_suffix(suf) {
            if stripped.chars().count() >= min_root {
                return stripped.to_string();
            }
        }
    }
    word.to_string()
}

fn clean_semantic_query(raw: &str, words: &[String]) -> String {
    if words.len() >= 2 {
        words.join(" ")
    } else {
        raw.to_string()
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
            .trim_start_matches("./")
            .trim_end_matches("/**")
            .trim_end_matches("/*")
            .trim_end_matches('/')
            .to_string();
        clean.is_empty() || path == clean || path.starts_with(&format!("{clean}/"))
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
    implementation_first: bool,
) -> Result<Vec<RankedCandidate>> {
    let normalized = query.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    let mut words = tokens(&normalized);
    let asks_for_tests = words.iter().any(|word| is_test_term(word));
    let test_requested = asks_for_tests && !implementation_first;
    if implementation_first && asks_for_tests {
        words.retain(|word| !is_test_term(word));
    }
    let lower = normalized.to_lowercase();
    let rrf_k = 30.0f64;

    let mut node_cache: BTreeMap<String, Node> = BTreeMap::new();
    let mut rrf_scores: BTreeMap<String, f64> = BTreeMap::new();
    let mut sources: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let mut line_hints: BTreeMap<String, u32> = BTreeMap::new();

    let symbol_only = mode.eq_ignore_ascii_case("symbol");
    let semantic_only = mode.eq_ignore_ascii_case("semantic");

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

    // --- Signal 2: AST-Aware FTS5 BM25 Search (with Cyrillic morphological prefix stems) ---
    if !semantic_only && !symbol_only && !words.is_empty() {
        let stems: Vec<String> = words
            .iter()
            .filter(|w| {
                !matches!(
                    w.as_str(),
                    "от" | "до" | "из" | "на" | "по" | "за" | "в" | "с"
                )
            })
            .map(|w| fts_stem(w))
            .collect();
        let active_stems = if stems.is_empty() { &words } else { &stems };
        // Try strict AND match when <= 3 focused terms; supplement with OR ranked by multi-stem overlap
        let and_query = active_stems
            .iter()
            .take(4)
            .map(|w| format!("\"{w}\"*"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let or_query = active_stems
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
        if active_stems.len() >= 2 && active_stems.len() <= 4 {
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
                    fts_rows.push((r, 1.45f64));
                }
            }
        }
        if fts_rows.len() < limit * 2 {
            if let Ok(rows) = fts_stmt.query_map(params![or_query, limit * 6], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            }) {
                for r in rows.flatten() {
                    fts_rows.push((r, 0.90f64));
                }
            }
        }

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
                .max_by_key(|(_, line)| count_terms(line, active_stems))
                .filter(|(_, line)| count_terms(line, active_stems) > 0)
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
                0.55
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
            let combined_hay = format!("{} {} {}", searchable(&path), node.name, body);
            let stem_hits = count_terms(&combined_hay, active_stems);
            let multi_stem_boost = 1.0 + (stem_hits.saturating_sub(1) as f64) * 0.65;
            let path_overlap = count_terms(&searchable(&path), active_stems) as f64 * 0.18;
            let contrib = ((mult * multi_stem_boost * test_factor * doc_factor)
                + path_overlap * doc_factor)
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
        let sem_q = if implementation_first && asks_for_tests {
            words.join(" ")
        } else {
            clean_semantic_query(&normalized, &words)
        };
        if let Ok(sem_hits) = semantic::search_symbol_vectors(db, &sem_q, limit * 2 + 16) {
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
                let is_tiny_type =
                    node.kind == "type" && node.span.end_line <= node.span.start_line + 1;
                let test_pen = if !test_requested && frameworks_like_test(&node.span.path) {
                    0.60
                } else if is_tiny_type {
                    0.72
                } else {
                    1.0
                };
                let base_mult = if has_non_ascii { 2.15 } else { 1.45 };
                let sem_weight = base_mult * test_pen * ((sim - 0.70).max(0.05) * 5.5).min(1.65);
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
    if implementation_first {
        for (id, score) in &mut rrf_scores {
            if node_cache.get(id).is_some_and(is_supporting_node)
                && !sources
                    .get(id)
                    .is_some_and(|signals| signals.contains("exact"))
            {
                *score *= 0.30;
            }
        }
    }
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

    // Mixed requests can keep one directly matched test without letting it displace code.
    let verification_candidate = if implementation_first && asks_for_tests {
        ranked
            .iter()
            .find(|(_, candidate)| is_test_node(&candidate.node) && has_direct_evidence(candidate))
            .cloned()
    } else {
        None
    };
    let mut filtered = budget::apply_relevance_cutoff(
        ranked,
        0.44,
        2,
        limit,
        |c| c.node.id.as_str(),
        |c| c.node.span.path.as_str(),
    );
    if let Some(test) = verification_candidate {
        if limit > 1
            && !filtered
                .iter()
                .any(|(_, candidate)| is_test_node(&candidate.node))
        {
            if filtered.len() == limit {
                filtered.pop();
            }
            filtered.push(test);
        }
    }
    Ok(filtered.into_iter().map(|(_, c)| c).collect())
}

fn frameworks_like_test(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("tests/")
        || lower.starts_with("__tests__/")
        || lower.contains(".test.")
        || lower.contains(".spec.")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.ends_with("_test.py")
        || lower.starts_with("test_")
}

fn is_test_term(word: &str) -> bool {
    matches!(word, "test" | "tests" | "spec" | "specs") || word.starts_with("тест")
}

fn is_test_node(node: &Node) -> bool {
    node.kind == "test" || frameworks_like_test(&node.span.path)
}

fn is_tooling_node(node: &Node) -> bool {
    let path = &node.span.path;
    let first = path.split('/').next().unwrap_or_default();
    matches!(first, "scripts" | "benches" | "benchmarks")
        || path.contains("/benches/")
        || matches!(node.name.as_str(), "benchmark" | "run_benchmark")
}

fn is_supporting_node(node: &Node) -> bool {
    is_test_node(node)
        || is_tooling_node(node)
        || is_prose_or_doc_path(&node.span.path, &node.language)
}

fn has_direct_evidence(candidate: &RankedCandidate) -> bool {
    candidate
        .reason
        .split('+')
        .any(|signal| matches!(signal, "exact" | "exact_symbol" | "bm25" | "sem" | "symbol"))
}

fn asks_for_implementation(query: &str) -> bool {
    let words = tokens(query);
    !words.first().is_some_and(|word| is_test_term(word))
        && !words.iter().any(|word| {
            matches!(
                word.as_str(),
                "benchmark"
                    | "benchmarks"
                    | "bench"
                    | "eval"
                    | "script"
                    | "scripts"
                    | "readme"
                    | "doc"
                    | "docs"
                    | "markdown"
                    | "changelog"
                    | "документация"
            ) || word.starts_with("бенчмарк")
                || word.starts_with("скрипт")
        })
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

fn has_flow_markers(query: &str) -> bool {
    let l = query.to_lowercase();
    const MARKERS: &[&str] = &[
        "как проходит",
        "цепоч",
        "от роут",
        "от http",
        "до баз",
        "до бд",
        "путь запрос",
        "где проверяется",
        "сквозн",
        "вебхук",
        "обработк",
        "how does",
        "from route",
        "to db",
        "to database",
        "end-to-end",
        "lifecycle",
        "pipeline",
        "flow",
        "trace",
    ];
    MARKERS.iter().any(|m| l.contains(m))
}

fn edge_signal_score(edge: &Edge, anchor: &Node, other: &Node, incoming: bool) -> i32 {
    let mut score = if edge.confidence == Confidence::Inferred {
        0
    } else {
        12
    };
    let opath = other.span.path.to_ascii_lowercase();
    let oname = other.name.to_ascii_lowercase();
    let anchor_dir = anchor.span.path.rsplit_once('/').map_or("", |(d, _)| d);
    let other_dir = other.span.path.rsplit_once('/').map_or("", |(d, _)| d);

    if incoming {
        if matches!(other.kind.as_str(), "route" | "api_route" | "entry_point")
            || opath.contains("/api/")
            || opath.ends_with("/route.ts")
            || opath.ends_with("/route.js")
            || opath.contains("webhook")
        {
            score += 45;
        } else if opath.contains("action")
            || opath.contains("handler")
            || opath.contains("cards/")
            || opath.contains("dispatch")
        {
            score += 32;
        } else if !frameworks_like_test(&opath) {
            score += 18;
        }
    } else {
        if edge.kind == "database" || opath.ends_with(".prisma") || opath.ends_with(".sql") {
            score += 34;
        }
        let write_verb = [
            "commit",
            "apply",
            "save",
            "write",
            "insert",
            "update",
            "delete",
            "cancel",
            "reject",
            "change",
            "transition",
            "handle",
            "dispatch",
            "press",
            "execute",
        ]
        .iter()
        .any(|v| oname.contains(v));
        let guard_verb = ["authorize", "guard", "validate", "parse", "verify"]
            .iter()
            .any(|v| oname.contains(v));
        let dto_noise = oname.starts_with("to") && oname.ends_with("dto")
            || oname.starts_with("load") && oname.ends_with("dto")
            || oname.starts_with("format");
        if write_verb {
            score += 48;
        } else if guard_verb {
            score += 32;
        }
        if !anchor_dir.is_empty() && anchor_dir == other_dir && !dto_noise {
            score += 16;
        }
        if dto_noise {
            score -= 14;
        }
    }
    score
}

fn find_best_test_for_nodes(
    db: &Connection,
    node_ids: &[String],
    visited_paths: &[String],
    scope_paths: &[String],
) -> Result<Option<(String, String, u32, String, Confidence)>> {
    // Returns (path, language, line, label, confidence)
    for nid in node_ids {
        let test_edges = direct_edges(db, nid, true, true, &["test", "call", "import"], None, 24)?;
        for edge in test_edges {
            let incoming = edge.target == *nid;
            let other_id = if incoming { &edge.source } else { &edge.target };
            let Some(other) = node_by_id(db, other_id)? else {
                continue;
            };
            let is_test = edge.kind == "test"
                || other.kind == "test"
                || frameworks_like_test(&other.span.path);
            if !is_test || !path_in_scope(&other.span.path, scope_paths) {
                continue;
            }
            let line = if edge.evidence.path == other.span.path && edge.evidence.start_line > 0 {
                edge.evidence.start_line
            } else {
                other.span.start_line.max(1)
            };
            let label = if other.kind == "file" {
                other
                    .span
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&other.name)
                    .to_string()
            } else {
                other.name.clone()
            };
            return Ok(Some((
                other.span.path,
                other.language,
                line,
                label,
                edge.confidence,
            )));
        }
    }

    // Fallback for Next.js / HTTP routes: look for E2E / integration test mentioning the static API route prefix
    for p in visited_paths {
        if let Some(idx) = p.find("api/") {
            let sub = &p[idx..];
            let static_segs: Vec<&str> = sub
                .split('/')
                .take_while(|seg| !seg.starts_with('[') && !seg.starts_with("route."))
                .collect();
            if static_segs.len() >= 2 {
                let route_frag = static_segs.join("/");
                let fts_q = static_segs
                    .iter()
                    .map(|s| format!("\"{s}\""))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                if let Ok(mut stmt) = db.prepare_cached(
                    "SELECT path, line, body FROM text_search WHERE text_search MATCH ?1 LIMIT 20",
                ) {
                    if let Ok(rows) = stmt.query_map([&fts_q], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, u32>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    }) {
                        for (tpath, tline, tbody) in rows.flatten() {
                            if frameworks_like_test(&tpath)
                                && path_in_scope(&tpath, scope_paths)
                                && tbody.contains(&route_frag)
                            {
                                let offset = tbody
                                    .lines()
                                    .position(|l| l.contains(&route_frag))
                                    .unwrap_or(0)
                                    as u32;
                                let lang = stored_file(db, &tpath)?
                                    .map_or_else(|| "TypeScript".into(), |(l, _, _)| l);
                                let fname = tpath.rsplit('/').next().unwrap_or(&tpath).to_string();
                                return Ok(Some((
                                    tpath,
                                    lang,
                                    tline + offset,
                                    fname,
                                    Confidence::Inferred,
                                )));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(None)
}

fn select_item_relations(
    db: &Connection,
    node: &Node,
    scope_paths: &[String],
    implementation_first: bool,
    include_execution_edges: bool,
) -> Result<(Vec<String>, Vec<String>)> {
    let edges = direct_edges(
        db,
        &node.id,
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
        28,
    )?;
    let mut incoming_scored = Vec::new();
    let mut outgoing_scored = Vec::new();
    let mut best_test = None;

    for edge in edges {
        let incoming = edge.target == node.id;
        let other_id = if incoming { &edge.source } else { &edge.target };
        let Some(other) = node_by_id(db, other_id)? else {
            continue;
        };
        if other.kind == "module" || !path_in_scope(&other.span.path, scope_paths) {
            continue;
        }
        let is_test =
            edge.kind == "test" || other.kind == "test" || frameworks_like_test(&other.span.path);
        let conf_suffix = if edge.confidence == Confidence::Inferred {
            " [?inferred]"
        } else {
            ""
        };

        if is_test {
            if best_test.is_none() {
                let line = if edge.evidence.path == other.span.path && edge.evidence.start_line > 0
                {
                    edge.evidence.start_line
                } else {
                    other.span.start_line.max(1)
                };
                let label = if other.kind == "file" {
                    other.span.path.rsplit('/').next().unwrap_or(&other.name)
                } else {
                    other.name.as_str()
                };
                best_test = Some((
                    format!("~ test {}:{} {label}{conf_suffix}", other.span.path, line),
                    other.span.path.clone(),
                ));
            }
            continue;
        }

        if !include_execution_edges
            || other.kind == "file"
            || (implementation_first && is_tooling_node(&other))
        {
            continue;
        }

        let sc = edge_signal_score(&edge, node, &other, incoming);
        if incoming {
            let line = if edge.evidence.path == other.span.path && edge.evidence.start_line > 0 {
                edge.evidence.start_line
            } else {
                other.span.start_line
            };
            incoming_scored.push((
                sc,
                format!(
                    "<- {} {}:{line} {}{conf_suffix}",
                    edge.kind, other.span.path, other.name
                ),
                other.span.path,
            ));
        } else {
            outgoing_scored.push((
                sc,
                format!(
                    "-> {} {}:{} {}{conf_suffix}",
                    edge.kind, other.span.path, other.span.start_line, other.name
                ),
                other.span.path,
            ));
        }
    }

    incoming_scored.sort_by(|a, b| b.0.cmp(&a.0));
    outgoing_scored.sort_by(|a, b| b.0.cmp(&a.0));
    incoming_scored.dedup_by(|a, b| a.1 == b.1);
    outgoing_scored.dedup_by(|a, b| a.1 == b.1);

    Ok(incoming_scored
        .into_iter()
        .take(2)
        .chain(outgoing_scored.into_iter().take(2))
        .map(|(_, relation, path)| (relation, path))
        .chain(best_test)
        .unzip())
}

fn build_evidence_chain(
    db: &Connection,
    anchor: &Node,
    scope_paths: &[String],
    implementation_first: bool,
    query: &str,
) -> Result<(Vec<String>, Vec<(String, String)>)> {
    let query_terms = tokens(query);
    let query_match = |node: &Node| count_terms(&searchable(&node.name), &query_terms) as i32 * 56;
    let mut files: Vec<(String, String)> =
        vec![(anchor.span.path.clone(), anchor.language.clone())];
    let mut chain_ids = vec![anchor.id.clone()];
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(anchor.id.clone());

    // 1. Best upstream entry chain (up to 2 hops: Entry -> Mid -> Anchor)
    let mut upstream_hops: Vec<(Node, String, u32, Confidence)> = Vec::new();
    let mut cur_target = anchor.clone();
    for _ in 0..2 {
        let in_edges = direct_edges(
            db,
            &cur_target.id,
            true,
            false,
            &["route", "api_client", "entry_point", "call"],
            None,
            20,
        )?;
        let mut best_in: Option<(i32, Node, Edge)> = None;
        for edge in in_edges {
            if visited.contains(&edge.source) || !path_in_scope(&edge.evidence.path, scope_paths) {
                continue;
            }
            let Some(caller) = node_by_id(db, &edge.source)? else {
                continue;
            };
            if matches!(caller.kind.as_str(), "file" | "module")
                || is_test_node(&caller)
                || (implementation_first && is_tooling_node(&caller))
                || !path_in_scope(&caller.span.path, scope_paths)
            {
                continue;
            }
            let sc = edge_signal_score(&edge, &cur_target, &caller, true) + query_match(&caller);
            if best_in.as_ref().is_none_or(|(b, _, _)| sc > *b) {
                best_in = Some((sc, caller, edge));
            }
        }
        if let Some((sc, caller, edge)) = best_in {
            if sc < 10 && !upstream_hops.is_empty() {
                break;
            }
            visited.insert(caller.id.clone());
            files.push((caller.span.path.clone(), caller.language.clone()));
            let is_terminal_entry =
                matches!(caller.kind.as_str(), "route" | "api_route" | "entry_point")
                    || caller.span.path.contains("/api/")
                    || caller.span.path.contains("webhook");
            upstream_hops.push((
                caller.clone(),
                edge.evidence.path,
                edge.evidence.start_line,
                edge.confidence,
            ));
            cur_target = caller;
            if is_terminal_entry {
                break;
            }
        } else {
            break;
        }
    }
    upstream_hops.reverse();

    // 2. Best downstream execution spine (up to 2 hops: Anchor -> Commit/Guard -> DB)
    let mut downstream_hops: Vec<(Node, String, u32, Confidence)> = Vec::new();
    let mut cur_src = anchor.clone();
    for _ in 0..2 {
        let out_edges = direct_edges(
            db,
            &cur_src.id,
            false,
            true,
            &["call", "database", "dataflow", "api_client"],
            None,
            24,
        )?;
        let mut best_out: Option<(i32, Node, Edge)> = None;
        for edge in out_edges {
            if visited.contains(&edge.target) || !path_in_scope(&edge.evidence.path, scope_paths) {
                continue;
            }
            let Some(callee) = node_by_id(db, &edge.target)? else {
                continue;
            };
            if matches!(callee.kind.as_str(), "file" | "module")
                || is_test_node(&callee)
                || (implementation_first && is_tooling_node(&callee))
                || !path_in_scope(&callee.span.path, scope_paths)
            {
                continue;
            }
            let sc = edge_signal_score(&edge, &cur_src, &callee, false) + query_match(&callee);
            if best_out.as_ref().is_none_or(|(b, _, _)| sc > *b) {
                best_out = Some((sc, callee, edge));
            }
        }
        if let Some((sc, callee, edge)) = best_out {
            if sc < 12 {
                break;
            }
            visited.insert(callee.id.clone());
            files.push((callee.span.path.clone(), callee.language.clone()));
            let is_db = edge.kind == "database" || callee.span.path.ends_with(".prisma");
            downstream_hops.push((
                callee.clone(),
                edge.evidence.path,
                edge.evidence.start_line,
                edge.confidence,
            ));
            cur_src = callee;
            if is_db {
                break;
            }
        } else {
            break;
        }
    }

    let mut lines = Vec::new();
    if !upstream_hops.is_empty() || !downstream_hops.is_empty() {
        let mut segments = Vec::new();
        for (u_node, ev_path, ev_line, conf) in &upstream_hops {
            files.push((ev_path.clone(), String::new()));
            chain_ids.push(u_node.id.clone());
            let inf = if *conf == Confidence::Inferred {
                " ?inferred"
            } else {
                ""
            };
            segments.push(format!(
                "{}:{} {} (->{ev_path}:{ev_line}{inf})",
                u_node.span.path, u_node.span.start_line, u_node.name
            ));
        }
        segments.push(format!(
            "{}:{} {}",
            anchor.span.path, anchor.span.start_line, anchor.name
        ));
        for (d_node, ev_path, ev_line, conf) in &downstream_hops {
            files.push((ev_path.clone(), String::new()));
            chain_ids.push(d_node.id.clone());
            let inf = if *conf == Confidence::Inferred {
                " ?inferred"
            } else {
                ""
            };
            segments.push(format!(
                "({ev_path}:{ev_line}{inf})-> {}:{} {}",
                d_node.span.path, d_node.span.start_line, d_node.name
            ));
        }
        lines.push(segments.join(" -> "));
    } else {
        files.clear();
    }

    let visited_paths: Vec<String> = std::iter::once(anchor.span.path.clone())
        .chain(files.iter().map(|(p, _)| p.clone()))
        .collect();
    if let Some((tpath, tlang, tline, tlabel, tconf)) =
        find_best_test_for_nodes(db, &chain_ids, &visited_paths, scope_paths)?
    {
        files.push((tpath.clone(), tlang));
        let inf = if tconf == Confidence::Inferred {
            " [?inferred]"
        } else {
            ""
        };
        lines.push(format!("~ test {tpath}:{tline} {tlabel}{inf}"));
    }

    Ok((lines, files))
}

fn referenced_files(pack: &ContextPack) -> BTreeSet<String> {
    pack.items
        .iter()
        .flat_map(|item| std::iter::once(&item.node.span.path).chain(&item.relation_files))
        .chain(pack.chain_files.iter().map(|(path, _)| path))
        .cloned()
        .collect()
}

fn indexed_hash(db: &Connection, path: &str) -> Result<Option<String>> {
    let mut stmt = db.prepare_cached("SELECT hash FROM files WHERE path = ?1")?;
    Ok(stmt.query_row([path], |row| row.get(0)).optional()?)
}

fn refresh_pack_staleness(root: &Path, db: &Connection, pack: &mut ContextPack) -> Result<()> {
    pack.stale_files.clear();
    for path in referenced_files(pack) {
        if indexed_hash(db, &path)?.is_some_and(|hash| is_stale(root, &path, &hash)) {
            pack.stale_files.insert(path);
        }
    }
    pack.stale = !pack.stale_files.is_empty();
    Ok(())
}

fn finish_with_minimal_context(pack: &mut ContextPack, query: &str) {
    let compact_target = pack
        .items
        .first()
        .map(|item| &item.node.span)
        .filter(|span| pack.max_tokens > 0 && !span.path.is_empty() && span.start_line > 0)
        .map(|span| {
            let normalized = query.trim().replace('\\', "/");
            let normalized = normalized.trim_start_matches("./");
            CompactTarget {
                path_in_query: normalized == span.path
                    || normalized
                        .strip_prefix(span.path.as_str())
                        .is_some_and(|suffix| suffix.starts_with([':', '#'])),
                span: span.clone(),
            }
        });
    let stale = compact_target
        .as_ref()
        .is_some_and(|target| pack.stale_files.contains(&target.span.path));
    *pack = ContextPack {
        project: std::mem::take(&mut pack.project),
        revision: pack.revision,
        level: std::mem::take(&mut pack.level),
        max_tokens: pack.max_tokens,
        stale,
        budget_exhausted: compact_target.is_none(),
        compact_target,
        ..ContextPack::default()
    };
    pack.used_tokens = budget::count_tokens(&format::render_context_acf(pack));
}

/// Trim to the requested budget, allowing one bare target span as the minimum useful reply.
fn enforce_pack_budget(pack: &mut ContextPack, query: &str) {
    let max_tokens = pack.max_tokens;
    let measure = |p: &ContextPack| budget::count_tokens(&format::render_context_acf(p));
    let mut cur = measure(pack);
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    if pack.repeat_unchanged {
        while pack.repeat_spans.len() > 1 && cur > max_tokens {
            pack.repeat_spans.pop();
            cur = measure(pack);
        }
        if cur <= max_tokens {
            pack.used_tokens = cur;
        } else {
            finish_with_minimal_context(pack, query);
        }
        return;
    }

    // 1. Drop [next] hint
    pack.omit_next = true;
    cur = measure(pack);
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 2. Drop inline code slices from back to front (L3/L4)
    for idx in (0..pack.items.len()).rev() {
        if pack.items[idx].code_slice.take().is_some() {
            cur = measure(pack);
            if cur <= max_tokens {
                pack.used_tokens = cur;
                return;
            }
        }
    }

    // 3. Drop conventions one by one
    while !pack.conventions.is_empty() && cur > max_tokens {
        pack.conventions.pop();
        cur = measure(pack);
    }
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 4. Drop doc comments
    pack.omit_docs = true;
    cur = measure(pack);
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 5. Drop memories & auto_delta
    while !pack.memories.is_empty() && cur > max_tokens {
        pack.memories.pop();
        cur = measure(pack);
    }
    if cur > max_tokens && pack.auto_delta.take().is_some() {
        cur = measure(pack);
    }
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 6. Trim secondary focus items down to top 3 while keeping [chain]
    while pack.items.len() > 3 && cur > max_tokens {
        pack.items.pop();
        cur = measure(pack);
    }
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 7. Trim per-item non-test relations from tail items first
    for idx in (0..pack.items.len()).rev() {
        while pack.items[idx].relations.len() > 1 && cur > max_tokens {
            if let Some(pos) = pack.items[idx]
                .relations
                .iter()
                .rposition(|r| !r.starts_with("~ test"))
            {
                pack.items[idx].relations.remove(pos);
                pack.items[idx].relation_files.remove(pos);
            } else {
                pack.items[idx].relations.pop();
                pack.items[idx].relation_files.pop();
            }
            cur = measure(pack);
        }
    }
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 8. Switch to compact coordinate mode (drops verbose signatures & language tags)
    pack.compact_coords_only = true;
    cur = measure(pack);
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }

    // 9. Trim chain lines & remaining items down to 1 essential coordinate
    while !pack.chain.is_empty() && cur > max_tokens {
        pack.chain.pop();
        if pack.chain.is_empty() {
            pack.chain_files.clear();
        }
        cur = measure(pack);
    }
    while pack.items.len() > 1 && cur > max_tokens {
        pack.items.pop();
        cur = measure(pack);
    }
    while !pack.items.is_empty() && !pack.items[0].relations.is_empty() && cur > max_tokens {
        pack.items[0].relations.pop();
        pack.items[0].relation_files.pop();
        cur = measure(pack);
    }
    // L0 fallback trimming if level == L0 with tiny budget
    while !pack.entry_points.is_empty() && cur > max_tokens {
        pack.entry_points.pop();
        cur = measure(pack);
    }
    while !pack.modules.is_empty() && cur > max_tokens {
        pack.modules.pop();
        cur = measure(pack);
    }
    if cur <= max_tokens {
        pack.used_tokens = cur;
    } else {
        finish_with_minimal_context(pack, query);
    }
}

fn focus_fingerprint(item: &ContextItem, detail_key: &str) -> String {
    let mut hash = blake3::Hasher::new();
    for part in std::iter::once(detail_key)
        .chain(item.node.metadata.get("body_hash").map(String::as_str))
        .chain(item.relations.iter().map(String::as_str))
        .chain(item.code_slice.as_deref())
    {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().to_hex().to_string()
}

/// Primary v0.3+ progressive context builder supporting L0..L4, BPE-budgeted context,
/// query-intent routing, inline feature chains + verification tests, and `/compact`-safe session dedup.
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
    let max_tokens = max_tokens.min(100_000);
    let clean_sid = session_id.map(str::trim).filter(|s| !s.is_empty());
    let detail_key =
        serde_json::to_string(&("context-v3", level.as_str(), max_tokens, scope_paths))?;
    let query_key = serde_json::to_string(&(&detail_key, query.trim()))?;

    let prev_session = clean_sid.and_then(|sid| delta::get_session(root, sid).ok().flatten());

    // Fast path for identical repeat query in the same session & revision when files are fresh
    if since_rev.is_none() {
        if let Some(last) = prev_session
            .as_ref()
            .filter(|prev| prev.last_revision == rev.revision)
            .and_then(|prev| prev.last_context.as_ref())
            .filter(|last| last.query_key == query_key)
        {
            let mut any_stale = false;
            for path in &last.files {
                if indexed_hash(&db, path)?.is_some_and(|hash| is_stale(root, path, &hash)) {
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
                    return Ok(repeat_pack);
                }
            }
        }
    }

    // Check SQLite query cache when session-specific state isn't requested
    let use_cache = clean_sid.is_none() && since_rev.is_none();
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
                return Ok(cached_pack);
            }
        }
    }

    let same_rev_followup = prev_session
        .as_ref()
        .is_some_and(|p| p.last_revision == rev.revision);
    // Omit repeating project-wide conventions on follow-up turns within the same session & revision
    let conventions = if same_rev_followup {
        Vec::new()
    } else {
        memory::read_conventions(root)
            .map(|c| c.rules)
            .unwrap_or_default()
    };

    // Auto-delta if session previously observed an older revision
    // Delta reports describe the whole project. A scoped source query must not attach one.
    let auto_delta = if scope_paths.is_empty() && (since_rev.is_some() || prev_session.is_some()) {
        delta::compute_delta(root, since_rev, clean_sid)
            .ok()
            .filter(|d| d.session_verified && !d.up_to_date)
    } else {
        None
    };

    if level == ContextLevel::L0 {
        let ov = overview_from(root, &db)?;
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
            modules: if scope_paths.is_empty() {
                ov.modules
            } else {
                Vec::new()
            },
            conventions,
            memories,
            auto_delta,
            ..ContextPack::default()
        };
        enforce_pack_budget(&mut pack, query);
        if let Some(sid) = clean_sid.filter(|_| !pack.budget_exhausted) {
            let last_context = since_rev.is_none().then_some(delta::DeliveredContext {
                query_key,
                top_spans: Vec::new(),
                files: entry_files,
                used_tokens: pack.used_tokens,
            });
            let _ = delta::record_session_context(
                root,
                sid,
                sid,
                rev.revision,
                &[],
                &BTreeMap::new(),
                last_context,
            );
        }
        return Ok(pack);
    }

    // Query-Intent Routing:
    // 1) Small-repo map -> 2) Exact File / Exact Symbol fast path (< 5ms, zero ONNX) -> 3) Flow/Hybrid RRF
    let small_repo = rev.files > 0 && rev.files <= 10 && query.trim().is_empty();
    let trimmed_q = query.trim().trim_start_matches("./").replace('\\', "/");
    let single_token_q = !trimmed_q.is_empty() && !trimmed_q.contains(char::is_whitespace);
    let is_flow = has_flow_markers(query);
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
                    node: resolved,
                    score: 1.0,
                    reason: "exact_file".into(),
                }]
            } else {
                syms.into_iter()
                    .enumerate()
                    .map(|(i, n)| RankedCandidate {
                        evidence_line: n.span.start_line,
                        node: n,
                        score: (1.0 - (i as f64) * 0.04).max(0.6),
                        reason: "exact_file".into(),
                    })
                    .collect()
            }
        } else {
            let mut exact_list = vec![RankedCandidate {
                evidence_line: resolved.span.start_line,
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
    let memories = if same_rev_followup {
        Vec::new()
    } else {
        memory::search_memory(root, Some(&db), query, &anchor_keys, 3).unwrap_or_default()
    };

    let chain_anchor = candidates.first().filter(|candidate| {
        level.includes_graph()
            && (is_flow || candidate.reason == "exact_symbol")
            && has_direct_evidence(candidate)
            && !matches!(candidate.node.kind.as_str(), "file" | "module" | "type")
            && !is_test_node(&candidate.node)
            && (!implementation_first || !is_supporting_node(&candidate.node))
    });
    let (chain, chain_files) = if let Some(anchor) = chain_anchor {
        build_evidence_chain(&db, &anchor.node, scope_paths, implementation_first, query)?
    } else {
        (Vec::new(), Vec::new())
    };
    let include_execution_edges = chain_anchor.is_some();
    let has_test_focus = candidates
        .iter()
        .any(|candidate| is_test_node(&candidate.node));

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
        chain,
        chain_files,
        ..ContextPack::default()
    };

    let prev_hashes = prev_session
        .as_ref()
        .filter(|p| p.last_revision == rev.revision)
        .map(|p| &p.seen_node_hashes);

    let mut span_dedup = SpanDeduplicator::default();

    for (index, cand) in candidates.into_iter().enumerate() {
        let path = cand.node.span.path.clone();
        let (relations, relation_files) = if level.includes_graph()
            && (include_execution_edges || (index == 0 && !has_test_focus))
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

        let mut code_slice = None;
        // An exact L3 lookup asks for this symbol's code. Neighbours still provide
        // navigable coordinates without repeating their bodies in the same response.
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
    enforce_pack_budget(&mut pack, query);

    if let Some(sid) = clean_sid.filter(|_| !pack.budget_exhausted) {
        let delivered_ids: Vec<String> =
            pack.items.iter().map(|item| item.node.id.clone()).collect();
        let delivered_hashes = pack
            .items
            .iter()
            .filter(|item| {
                !pack.stale
                    && !pack.compact_coords_only
                    && !item.seen_unchanged
                    && (!pack.omit_docs || !item.node.metadata.contains_key("doc"))
            })
            .map(|item| (item.node.id.clone(), focus_fingerprint(item, &detail_key)))
            .collect();
        let last_context = if !pack.stale && since_rev.is_none() && pack.compact_target.is_none() {
            Some(delta::DeliveredContext {
                query_key,
                top_spans: pack
                    .items
                    .iter()
                    .take(4)
                    .map(|item| {
                        let span = &item.node.span;
                        format!("{}:{}-{}", span.path, span.start_line, span.end_line)
                    })
                    .collect(),
                files: referenced_files(&pack),
                used_tokens: pack.used_tokens,
            })
        } else {
            None
        };
        let _ = delta::record_session_context(
            root,
            sid,
            sid,
            rev.revision,
            &delivered_ids,
            &delivered_hashes,
            last_context,
        );
    } else if use_cache
        && !pack.stale
        && !pack.compact_coords_only
        && !pack.budget_exhausted
        && pack.compact_target.is_none()
    {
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
