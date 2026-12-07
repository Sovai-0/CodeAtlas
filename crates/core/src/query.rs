use crate::{
    budget::{self, ContextLevel, SpanDeduplicator},
    database, delta, flow, format, index, index_dir, memory, now, project_name, semantic,
    source_path, Change, Config,
};
use anyhow::{bail, Context, Result};
use atlas_contract::{Confidence, DataOperation, Edge, Graph, Node, Reference, Span, GRAPH_KINDS};
use rusqlite::{params, Connection, OptionalExtension, ToSql};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    time::{Instant, SystemTime},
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_spans: Vec<Span>,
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

fn navigation_terms(words: &[String]) -> Vec<String> {
    if words.iter().filter(|word| !word.is_ascii()).count() * 2 <= words.len() {
        return words.to_vec();
    }
    const CODE_TERMS: &[(&str, &str)] = &[
        ("отмен", "cancel"),
        ("брон", "book"),
        ("ссыл", "link"),
        ("статус", "status"),
        ("клиент", "customer"),
        ("сесс", "session"),
        ("истеч", "expir"),
        ("истёк", "expir"),
        ("истек", "expir"),
        ("сотруд", "staff"),
        ("страниц", "page"),
        ("защищ", "protect"),
        ("актор", "actor"),
        ("загруз", "load"),
        ("провер", "validat"),
        ("свеж", "fresh"),
        ("устар", "stale"),
        ("кэш", "cache"),
        ("кеш", "cache"),
        ("файл", "file"),
        ("повтор", "repeat"),
    ];
    let mut expanded = Vec::new();
    for word in words {
        if let Some((_, alias)) = CODE_TERMS
            .iter()
            .find(|(prefix, _)| word.starts_with(prefix))
        {
            add_token(&mut expanded, alias);
        }
    }
    for word in words {
        add_token(&mut expanded, word);
    }
    expanded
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
    lexical_terms: usize,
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
    let lexical_words = navigation_terms(&words);
    let lower = normalized.to_lowercase();
    let rrf_k = 30.0f64;

    let mut node_cache: BTreeMap<String, Node> = BTreeMap::new();
    let mut rrf_scores: BTreeMap<String, f64> = BTreeMap::new();
    let mut sources: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let mut line_hints: BTreeMap<String, u32> = BTreeMap::new();
    let mut lexical_terms = BTreeMap::new();
    let mut diagnostic_anchors = BTreeSet::new();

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

        // Exact identifier tokens inside multi-word queries (e.g. `atlas_context`, `cancelOrderByToken`)
        let raw_identifiers: Vec<String> = normalized
            .split_whitespace()
            .map(|tok| {
                tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
                    .to_string()
            })
            .filter(|tok| {
                tok.len() >= 4
                    && (tok.contains('_')
                        || (tok.chars().any(char::is_uppercase)
                            && tok.chars().any(char::is_lowercase)))
            })
            .collect();
        if !raw_identifiers.is_empty() {
            let mut ident_stmt = db.prepare_cached(
                r"SELECT data FROM nodes
                  WHERE name = ?1 COLLATE NOCASE
                    AND kind NOT IN ('file','module')
                  ORDER BY (kind = 'test') ASC, length(path), start_line LIMIT 6",
            )?;
            for ident in raw_identifiers.iter().take(4) {
                let rows = ident_stmt.query_map(params![ident], row_json::<Node>)?;
                for (rank, row) in rows.enumerate() {
                    let node = row?;
                    if !path_in_scope(&node.span.path, scope_paths) {
                        continue;
                    }
                    let t_mult = if !test_requested && is_test_node(&node) {
                        0.30
                    } else {
                        1.0
                    };
                    *rrf_scores.entry(node.id.clone()).or_default() +=
                        (2.85 * t_mult) / (rrf_k + rank as f64 + 1.0);
                    sources.entry(node.id.clone()).or_default().insert("symbol");
                    line_hints
                        .entry(node.id.clone())
                        .or_insert(node.span.start_line);
                    node_cache.insert(node.id.clone(), node);
                }
            }
        }

        // Per-word indexed symbol lookup
        let mut word_stmt = db.prepare_cached(
            r"SELECT data FROM nodes
              WHERE (name = ?1 COLLATE NOCASE OR name LIKE ?2 ESCAPE '\')
                AND kind NOT IN ('file','module')
              ORDER BY (name = ?1 COLLATE NOCASE) DESC, (kind = 'test') ASC, length(name), path LIMIT 10",
        )?;
        for word in lexical_words.iter().take(8) {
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
        let stems: Vec<String> = lexical_words
            .iter()
            .filter(|w| {
                !matches!(
                    w.as_str(),
                    "от" | "до" | "из" | "на" | "по" | "за" | "в" | "с"
                )
            })
            .map(|w| fts_stem(w))
            .collect();
        let active_stems = if stems.is_empty() {
            &lexical_words
        } else {
            &stems
        };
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
        let diagnostic = diagnostic_terms(query);
        if !diagnostic.is_empty() {
            let predicate = diagnostic
                .iter()
                .map(|term| format!("\"{term}\"*"))
                .collect::<Vec<_>>()
                .join(" OR ");
            let subjects = lexical_words
                .iter()
                .filter(|word| matches!(word.as_str(), "session" | "cache" | "token"))
                .map(|word| format!("\"{word}\"*"))
                .collect::<Vec<_>>()
                .join(" OR ");
            let predicate = if subjects.is_empty() {
                predicate
            } else {
                format!("({predicate}) AND ({subjects})")
            };
            if let Ok(rows) = fts_stmt.query_map(params![predicate, limit * 3], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            }) {
                for row in rows.flatten() {
                    fts_rows.push((row, 0.85));
                }
            }
        }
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
        {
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

        let mut best_fts: BTreeMap<String, (f64, u32, usize)> = BTreeMap::new();
        for (rank, ((nid, path, start_line, _bm25, body), mult)) in fts_rows.into_iter().enumerate()
        {
            if !path_in_scope(&path, scope_paths) {
                continue;
            }
            let (best_offset, line_matches) = body
                .lines()
                .enumerate()
                .map(|(idx, line)| (idx as u32, count_terms(line, active_stems)))
                .max_by_key(|(idx, matches)| (*matches, std::cmp::Reverse(*idx)))
                .unwrap_or_default();
            let guard_offset =
                diagnostic_guard_in_text(&body, diagnostic).map(|offset| offset as u32);
            let target_line = start_line + guard_offset.unwrap_or(best_offset);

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
            let diagnostic_bonus = if guard_offset.is_some() && !is_test && node.kind != "file" {
                if !is_supporting_node(&node) {
                    diagnostic_anchors.insert(node.id.clone());
                }
                0.046 + 0.012 * lexical_overlap(&node.name, &lexical_words) as f64
            } else {
                0.0
            };
            let contrib = ((mult * multi_stem_boost * test_factor * doc_factor)
                + path_overlap * doc_factor)
                / (rrf_k + rank as f64 + 1.0)
                + diagnostic_bonus;
            let line = if line_matches == 0 && guard_offset.is_none() {
                node.span.start_line
            } else {
                target_line.clamp(node.span.start_line, node.span.end_line)
            };
            let strength = stem_hits.max(2 * usize::from(guard_offset.is_some()));
            let best = best_fts
                .entry(node.id.clone())
                .or_insert((contrib, line, strength));
            if contrib > best.0 || (contrib == best.0 && line < best.1) {
                *best = (contrib, line, strength);
            }
            node_cache.insert(node.id.clone(), node);
        }
        for (id, (contrib, line, terms)) in best_fts {
            *rrf_scores.entry(id.clone()).or_default() += contrib;
            sources.entry(id.clone()).or_default().insert("bm25");
            line_hints.insert(id.clone(), line);
            lexical_terms.insert(id, terms);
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
        let mut boosts = BTreeMap::<String, f64>::new();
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
                let boost = boosts.entry(neighbor.id.clone()).or_default();
                *boost = boost.max(seed_score * 0.22);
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
        for (id, boost) in boosts {
            *rrf_scores.entry(id).or_default() += boost;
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
            let is_exact = sources
                .get(id)
                .is_some_and(|signals| signals.contains("exact"));
            if is_exact {
                continue;
            }
            if let Some(node) = node_cache.get(id) {
                if is_supporting_node(node) {
                    *score *= 0.30;
                } else if matches!(node.kind.as_str(), "file" | "module") {
                    *score *= if is_barrel_path(&node.span.path) {
                        0.24
                    } else {
                        0.42
                    };
                } else if node.kind == "type"
                    && node.span.end_line <= node.span.start_line.saturating_add(2)
                {
                    *score *= 0.58;
                }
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
                    lexical_terms: lexical_terms.get(&id).copied().unwrap_or(0),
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
    let verification_anchor = implementation_first
        .then(|| {
            ranked
                .iter()
                .find(|(_, c)| diagnostic_anchors.contains(&c.node.id))
                .cloned()
        })
        .flatten();
    let mut filtered = budget::apply_relevance_cutoff(
        ranked,
        0.44,
        2,
        limit,
        |c| c.node.id.as_str(),
        |c| c.node.span.path.as_str(),
    );
    if let Some(guard) = verification_anchor {
        let first_guard = filtered
            .iter()
            .position(|(_, c)| c.node.id == guard.1.node.id);
        if limit >= 3 && first_guard.is_none_or(|index| index >= 3) {
            if let Some(index) = first_guard {
                filtered.remove(index);
            }
            filtered.insert(2.min(filtered.len()), guard);
            filtered.truncate(limit);
        }
    }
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

fn is_barrel_path(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(
        base,
        "index.ts"
            | "index.tsx"
            | "index.js"
            | "index.jsx"
            | "index.mjs"
            | "mod.rs"
            | "__init__.py"
    )
}

fn is_supporting_node(node: &Node) -> bool {
    is_test_node(node)
        || is_tooling_node(node)
        || is_prose_or_doc_path(&node.span.path, &node.language)
}

fn has_direct_evidence(candidate: &RankedCandidate) -> bool {
    let mut signals = candidate.reason.split('+');
    signals.any(|signal| matches!(signal, "exact" | "exact_symbol" | "symbol"))
        || candidate.lexical_terms >= 2
        || (candidate.lexical_terms == 1 && candidate.reason.contains("sem"))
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
        } else if opath.contains("/cli/")
            || opath.ends_with("/mcp.rs")
            || opath.ends_with("/main.rs")
            || opath.contains("/controllers/")
            || opath.contains("/commands/")
        {
            score += 36;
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
        let guard_verb = [
            "authorize",
            "guard",
            "validate",
            "parse",
            "verify",
            "stale",
            "fresh",
            "expir",
            "check",
        ]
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
    nodes: &[&Node],
    scope_paths: &[String],
    terms: &[String],
    goal: EvidenceGoal,
    diagnostic: &[&str],
) -> Result<Option<(String, String, u32, String, Confidence)>> {
    let mut best = None;
    let mut candidate_scores = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let test_edges = direct_edges(db, &node.id, true, false, &["test", "call"], None, 96)?;
        for edge in test_edges {
            if !path_in_scope(&edge.evidence.path, scope_paths) {
                continue;
            }
            let Some(test) = node_by_id(db, &edge.source)? else {
                continue;
            };
            if !is_test_node(&test) || !path_in_scope(&test.span.path, scope_paths) {
                continue;
            }
            let line = edge.evidence.start_line;
            let path = &test.span.path;
            if !sources.contains_key(path) {
                sources.insert(
                    path.clone(),
                    stored_file(db, path)?
                        .map(|(_, text, _)| text)
                        .unwrap_or_default(),
                );
            }
            let source: &str = &sources[path];
            let decl = db
                .query_row(
                    "SELECT data FROM nodes WHERE path = ?1 AND start_line BETWEEN ?2 AND ?3
                 AND kind = 'test' ORDER BY start_line DESC LIMIT 1",
                    params![path, line.saturating_sub(44), line],
                    row_json::<Node>,
                )
                .optional()?;
            let start = decl.as_ref().map_or_else(
                || {
                    if test.kind == "file" {
                        line
                    } else {
                        test.span.start_line.max(1)
                    }
                },
                |case| case.span.start_line,
            );
            let body = source
                .lines()
                .skip(start.saturating_sub(1) as usize)
                .take(30)
                .enumerate()
                .take_while(|(i, line)| *i == 0 || !is_next_test_declaration(line))
                .map(|(_, line)| line)
                .collect::<Vec<_>>()
                .join("\n");
            let name = decl.as_ref().unwrap_or(&test).name.as_str();
            let score = 20 - index.min(8) as i32
                + 8 * lexical_overlap(&body, terms) as i32
                + 7 * lexical_overlap(name, terms) as i32
                + 3 * lexical_overlap(path, terms) as i32
                + test_evidence_score(&body, goal, diagnostic)
                + if edge.kind == "test" { 4 } else { 0 };
            let key = (path.clone(), start);
            if candidate_scores.get(&key).is_some_and(|old| *old >= score) {
                continue;
            }
            candidate_scores.insert(key, score);
            if best.as_ref().is_none_or(|(old, _)| score > *old) {
                best = Some((
                    score,
                    (
                        path.clone(),
                        test.language.clone(),
                        start,
                        name.to_owned(),
                        edge.confidence,
                    ),
                ));
            }
        }
    }
    if let Some((_, test)) = best {
        return Ok(Some(test));
    }

    // Some integration tests exercise a static route over HTTP without importing it.
    for node in nodes {
        let Some((_, suffix)) = node.span.path.split_once("api/") else {
            continue;
        };
        let route: Vec<_> = std::iter::once("api")
            .chain(suffix.split('/'))
            .take_while(|part| !part.starts_with('[') && !part.starts_with("route."))
            .collect();
        if route.len() < 2 {
            continue;
        }
        let fragment = route.join("/");
        let query = route
            .iter()
            .map(|part| format!("\"{part}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut stmt = db.prepare_cached(
            "SELECT path, line, body FROM text_search WHERE text_search MATCH ?1 ORDER BY rank LIMIT 30",
        )?;
        let rows = stmt.query_map([query], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (path, line, body) = row?;
            if !frameworks_like_test(&path) || !path_in_scope(&path, scope_paths) {
                continue;
            }
            if let Some(offset) = body.lines().position(|text| text.contains(&fragment)) {
                let language = stored_file(db, &path)?.map_or(String::new(), |(lang, _, _)| lang);
                return Ok(Some((
                    path,
                    language,
                    line + offset as u32,
                    fragment,
                    Confidence::Inferred,
                )));
            }
        }
    }
    Ok(None)
}

fn is_next_test_declaration(line: &str) -> bool {
    [
        "it(",
        "test(",
        "describe(",
        "#[test]",
        "fn test_",
        "def test_",
    ]
    .iter()
    .any(|prefix| line.trim_start().starts_with(prefix))
}

fn test_evidence_score(body: &str, goal: EvidenceGoal, diagnostic: &[&str]) -> i32 {
    let check = body.contains("expect(") || body.contains("assert");
    if !check {
        return 0;
    }
    let body = body.to_lowercase();
    match goal {
        EvidenceGoal::Write => {
            8 + if [".findunique", ".findfirst", ".findmany", "select "]
                .iter()
                .any(|term| body.contains(term))
            {
                22
            } else {
                0
            }
        }
        EvidenceGoal::Diagnose => {
            8 + 80 * i32::from(diagnostic.iter().any(|term| body.contains(term)))
        }
        EvidenceGoal::Navigate => 8,
    }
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

#[derive(Default)]
struct EvidenceChain {
    lines: Vec<String>,
    files: Vec<(String, String)>,
    test_span: Option<(String, u32)>,
    reads: Vec<Span>,
    confirmed_write: bool,
    relevance: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EvidenceGoal {
    Navigate,
    Write,
    Diagnose,
}

impl EvidenceGoal {
    fn from_query(query: &str) -> Self {
        let query = searchable(query).to_lowercase();
        if [
            "persist",
            "database update",
            "database write",
            "write to",
            "status database",
            "status in the database",
            "status in db",
            "database status",
            "записыва",
            "запись в баз",
            "запись статуса",
            "меняется статус",
            "статус в баз",
        ]
        .iter()
        .any(|term| query.contains(term))
        {
            Self::Write
        } else if [
            "expir",
            "stale",
            "freshness",
            "invalidat",
            "redirect",
            "истёк",
            "истек",
            "истеч",
            "свежест",
            "устарев",
            "просроч",
        ]
        .iter()
        .any(|term| query.contains(term))
        {
            Self::Diagnose
        } else {
            Self::Navigate
        }
    }
}

#[derive(Clone)]
struct ChainHop {
    node: Node,
    edge: Edge,
    rank: i32,
}

fn specific_lexical_score(text: &str, terms: &[String]) -> i32 {
    let name_terms = searchable(text).to_lowercase();
    terms
        .iter()
        .map(|term| {
            let matched = name_terms
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| {
                    word.starts_with(term.as_str()) || (word.len() >= 4 && term.starts_with(word))
                });
            if !matched {
                0
            } else if matches!(
                term.as_str(),
                "file" | "files" | "data" | "item" | "items" | "node" | "nodes" | "test" | "tests"
            ) {
                6
            } else {
                16
            }
        })
        .sum()
}

fn chain_neighbors(
    db: &Connection,
    anchor: &Node,
    incoming: bool,
    includes: impl Fn(&Node, &Edge) -> bool,
    terms: &[String],
    candidate_affinity: &BTreeMap<String, i32>,
) -> Result<Vec<ChainHop>> {
    let kinds: &[&str] = if incoming {
        &["route", "api_client", "entry_point", "call"]
    } else {
        &["call", "database", "api_client"]
    };
    let mut hops = Vec::new();
    for edge in direct_edges(db, &anchor.id, incoming, !incoming, kinds, None, 96)? {
        let id = if incoming { &edge.source } else { &edge.target };
        let Some(node) = node_by_id(db, id)? else {
            continue;
        };
        if id == &anchor.id
            || matches!(node.kind.as_str(), "file" | "module")
            || is_test_node(&node)
            || !includes(&node, &edge)
        {
            continue;
        }
        let lexical = specific_lexical_score(&node.name, terms);
        let semantic_boost = candidate_affinity.get(&node.id).copied().unwrap_or(0);
        let rank = edge_signal_score(&edge, anchor, &node, incoming) + lexical + semantic_boost;
        hops.push(ChainHop { node, edge, rank });
    }
    hops.sort_by(|a, b| {
        b.rank
            .cmp(&a.rank)
            .then(a.edge.evidence.start_line.cmp(&b.edge.evidence.start_line))
            .then(a.node.id.cmp(&b.node.id))
    });
    let mut seen = BTreeSet::new();
    hops.retain(|hop| seen.insert((hop.node.id.clone(), hop.edge.operation)));
    Ok(hops)
}

fn lexical_overlap(text: &str, terms: &[String]) -> usize {
    let name_terms = searchable(text).to_lowercase();
    terms
        .iter()
        .filter(|term| {
            name_terms
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| {
                    word.starts_with(term.as_str()) || (word.len() >= 4 && term.starts_with(word))
                })
        })
        .count()
}

fn diagnostic_terms(query: &str) -> &'static [&'static str] {
    let query = query.to_lowercase();
    if ["expir", "истёк", "истек", "истеч", "просроч"]
        .iter()
        .any(|term| query.contains(term))
    {
        &["expir", "ttl", "истёк", "истек", "истеч", "просроч"]
    } else if ["stale", "freshness", "устарев", "свежест", "invalidat"]
        .iter()
        .any(|term| query.contains(term))
    {
        &["stale", "fresh", "invalidat", "устарев", "свежест"]
    } else {
        &[]
    }
}

fn diagnostic_guard_in_text(source: &str, terms: &[&str]) -> Option<usize> {
    if terms.is_empty() {
        return None;
    }
    source.lines().position(|line| {
        let line = line.trim().to_lowercase();
        (line.starts_with("if ") || line.starts_with("if(") || line.starts_with("match "))
            && terms.iter().any(|term| line.contains(term))
    })
}

fn diagnostic_site(db: &Connection, node: &Node, terms: &[&str]) -> Result<Option<Span>> {
    if terms.is_empty() {
        return Ok(None);
    }
    let Some((_, text, _)) = stored_file(db, &node.span.path)? else {
        return Ok(None);
    };
    let body = slice(&text, node.span.start_line, node.span.end_line).0;
    Ok(diagnostic_guard_in_text(&body, terms).map(|offset| {
        let line = node.span.start_line + offset as u32;
        Span {
            path: node.span.path.clone(),
            start_line: line,
            end_line: line,
        }
    }))
}

fn choose_downstream(
    db: &Connection,
    anchor: &Node,
    includes: &impl Fn(&Node, &Edge) -> bool,
    terms: &[String],
    candidate_affinity: &BTreeMap<String, i32>,
    goal: EvidenceGoal,
    diagnostic: &[&str],
    depth: usize,
    visited: &mut BTreeSet<String>,
) -> Result<(i32, Vec<ChainHop>)> {
    let mut best = (0, Vec::new());
    if depth == 0 {
        return Ok(best);
    }
    let mut neighbors = chain_neighbors(db, anchor, false, includes, terms, candidate_affinity)?;
    neighbors.retain(|hop| !visited.contains(&hop.node.id) && hop.rank >= 12);
    if goal == EvidenceGoal::Write {
        // Keep a proven mutation in the beam even when its model name is generic.
        neighbors.sort_by_key(|hop| {
            if hop.edge.operation == Some(DataOperation::Write) {
                (false, hop.edge.evidence.start_line)
            } else {
                (true, 0)
            }
        });
    } else if goal == EvidenceGoal::Diagnose {
        // Add the diagnostic condition before applying the beam limit.
        for hop in &mut neighbors {
            if diagnostic_site(db, &hop.node, diagnostic)?.is_some() {
                hop.rank += 110;
            }
        }
        neighbors.sort_by(|a, b| b.rank.cmp(&a.rank));
    }
    for hop in neighbors.into_iter().take(2) {
        visited.insert(hop.node.id.clone());
        let (tail_score, tail) = if hop.edge.kind == "database" {
            (0, Vec::new())
        } else {
            choose_downstream(
                db,
                &hop.node,
                includes,
                terms,
                candidate_affinity,
                goal,
                diagnostic,
                depth - 1,
                visited,
            )?
        };
        visited.remove(&hop.node.id);
        let effect_score = match (goal, hop.edge.operation) {
            (EvidenceGoal::Write, Some(DataOperation::Write)) => 180,
            (EvidenceGoal::Write, Some(DataOperation::Read)) => -30,
            (EvidenceGoal::Diagnose, _) if hop.edge.kind == "database" => -40,
            (EvidenceGoal::Diagnose, _)
                if diagnostic_site(db, &hop.node, diagnostic)?.is_some() =>
            {
                145
            }
            _ => 0,
        };
        let specific = specific_lexical_score(&hop.node.name, terms);
        let rank =
            if goal == EvidenceGoal::Write && hop.edge.operation == Some(DataOperation::Write) {
                24 * i32::from(
                    terms
                        .iter()
                        .any(|term| term.eq_ignore_ascii_case(&hop.node.name)),
                )
            } else if goal == EvidenceGoal::Diagnose {
                5 + specific + hop.rank / 4
            } else {
                hop.rank / 2
            };
        let score = rank + effect_score + tail_score * 4 / 5;
        if score > best.0 {
            best = (score, std::iter::once(hop).chain(tail).collect());
        }
    }
    Ok(best)
}

fn is_chain_entry(node: &Node) -> bool {
    matches!(node.kind.as_str(), "route" | "api_route" | "entry_point")
        || node.span.path.contains("/api/")
}

fn build_evidence_chain(
    db: &Connection,
    anchor: &Node,
    scope_paths: &[String],
    implementation_first: bool,
    query: &str,
    max_hops: usize,
    goal: EvidenceGoal,
    candidate_affinity: &BTreeMap<String, i32>,
) -> Result<EvidenceChain> {
    let terms = navigation_terms(&tokens(query));
    let diagnostic = diagnostic_terms(query);
    let includes = |node: &Node, edge: &Edge| {
        path_in_scope(&node.span.path, scope_paths)
            && path_in_scope(&edge.evidence.path, scope_paths)
            && (!implementation_first || !is_tooling_node(node))
    };
    let mut visited = BTreeSet::from([anchor.id.clone()]);
    let mut upstream = Vec::new();
    let mut current = anchor;
    for _ in 0..max_hops.min(2) {
        if is_chain_entry(current) {
            break;
        }
        let mut neighbors =
            chain_neighbors(db, current, true, includes, &terms, candidate_affinity)?;
        if goal == EvidenceGoal::Diagnose
            && terms
                .iter()
                .any(|term| term == "page" || term.starts_with("страниц"))
        {
            let entry_score = |hop: &ChainHop| {
                let path = &hop.node.span.path;
                let is_page = path
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name.starts_with("page.") || name.starts_with("layout."));
                let is_guard = ["require", "guard", "redirect"]
                    .iter()
                    .any(|word| hop.node.name.to_lowercase().contains(word));
                hop.rank
                    + if is_page {
                        80
                    } else if is_guard {
                        36
                    } else if is_chain_entry(&hop.node) {
                        -45
                    } else {
                        0
                    }
            };
            neighbors.sort_by_cached_key(|hop| std::cmp::Reverse(entry_score(hop)));
        }
        let Some(hop) = neighbors
            .into_iter()
            .find(|hop| !visited.contains(&hop.node.id))
        else {
            break;
        };
        visited.insert(hop.node.id.clone());
        upstream.push(hop);
        current = &upstream.last().expect("just pushed").node;
    }

    let (score, downstream) = choose_downstream(
        db,
        anchor,
        &includes,
        &terms,
        candidate_affinity,
        goal,
        diagnostic,
        max_hops,
        &mut visited,
    )?;
    visited.extend(downstream.iter().map(|hop| hop.node.id.clone()));
    let branch = if goal == EvidenceGoal::Diagnose {
        let mut alternate = None;
        let mut best_score = 0;
        let primary_names: Vec<_> = std::iter::once(anchor)
            .chain(downstream.iter().map(|hop| &hop.node))
            .map(|node| node.name.as_str())
            .collect();
        let new_terms: Vec<_> = terms
            .iter()
            .filter(|term| {
                !primary_names
                    .iter()
                    .any(|name| lexical_overlap(name, std::slice::from_ref(*term)) != 0)
            })
            .cloned()
            .collect();
        for from in std::iter::once(anchor)
            .chain(upstream.iter().map(|hop| &hop.node))
            .chain(downstream.iter().map(|hop| &hop.node))
        {
            let neighbors = chain_neighbors(db, from, false, includes, &terms, candidate_affinity)?;
            for hop in neighbors
                .into_iter()
                .filter(|hop| hop.edge.kind == "call" && !visited.contains(&hop.node.id))
            {
                let shared = lexical_overlap(&hop.node.name, &terms);
                let added = lexical_overlap(&hop.node.name, &new_terms);
                let rank = added * 3 + shared;
                let loader = shared > 0
                    && tokens(&hop.node.name)
                        .iter()
                        .any(|word| matches!(word.as_str(), "load" | "fetch"));
                if (loader || (added > 0 && shared >= 2)) && rank > best_score {
                    best_score = rank;
                    alternate = Some((from, hop));
                }
            }
        }
        alternate
    } else {
        None
    };

    let mut result = EvidenceChain::default();
    let diagnostic_sites: Vec<_> = std::iter::once(anchor)
        .chain(downstream.iter().map(|hop| &hop.node))
        .map(|node| diagnostic_site(db, node, diagnostic))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    result.confirmed_write = downstream
        .iter()
        .any(|h| h.edge.operation == Some(DataOperation::Write));
    result.relevance = score.min(105)
        + if goal == EvidenceGoal::Diagnose && !diagnostic_sites.is_empty() {
            100
        } else {
            0
        }
        + if upstream.last().is_some_and(|hop| is_chain_entry(&hop.node)) {
            22
        } else {
            0
        }
        + if result.confirmed_write && goal == EvidenceGoal::Write {
            140
        } else {
            0
        }
        + if branch.is_some() { 18 } else { 0 };
    if !upstream.is_empty() || !downstream.is_empty() {
        let coord =
            |node: &Node| format!("{}:{} {}", node.span.path, node.span.start_line, node.name);
        let inferred = |hop: &ChainHop| {
            if hop.edge.confidence == Confidence::Inferred {
                " ?inferred"
            } else {
                ""
            }
        };
        let evidence = |hop: &ChainHop| {
            format!(
                "{}:{}{}",
                hop.edge.evidence.path,
                hop.edge.evidence.start_line,
                inferred(hop)
            )
        };
        let mut segments: Vec<_> = upstream
            .iter()
            .rev()
            .map(|hop| format!("{} (at {})", coord(&hop.node), evidence(hop)))
            .collect();
        segments.push(coord(anchor));
        for hop in &downstream {
            let kind = match hop.edge.operation {
                Some(DataOperation::Write) => " write",
                Some(DataOperation::Read) => " read",
                None => "",
            };
            segments.push(format!("(at {}{kind}) {}", evidence(hop), coord(&hop.node)));
        }
        result.lines.push(segments.join(" -> "));
        if let Some((from, hop)) = &branch {
            result.lines.push(format!(
                "also from {}:{} (at {}) -> {}",
                from.span.path,
                from.span.start_line,
                evidence(hop),
                coord(&hop.node)
            ));
        }
        result
            .files
            .push((anchor.span.path.clone(), anchor.language.clone()));
        for hop in upstream
            .iter()
            .chain(&downstream)
            .chain(branch.iter().map(|(_, hop)| hop))
        {
            result
                .files
                .push((hop.node.span.path.clone(), hop.node.language.clone()));
            result
                .files
                .push((hop.edge.evidence.path.clone(), String::new()));
        }
        result
            .files
            .sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        result.files.dedup_by(|a, b| a.0 == b.0);
    }

    let chain_nodes: Vec<_> = std::iter::once(anchor)
        .chain(upstream.iter().map(|hop| &hop.node))
        .chain(downstream.iter().map(|hop| &hop.node))
        .chain(branch.iter().map(|(_, hop)| &hop.node))
        .collect();
    if let Some((path, language, line, label, confidence)) =
        find_best_test_for_nodes(db, &chain_nodes, scope_paths, &terms, goal, diagnostic)?
    {
        let inf = if confidence == Confidence::Inferred {
            " [?inferred]"
        } else {
            ""
        };
        result
            .lines
            .push(format!("~ test {path}:{line} {label}{inf}"));
        result.files.push((path.clone(), language));
        result.test_span = Some((path, line));
    }

    // Windows are separate from symbol extents. Prefer the mutation or the alternate
    // required by the diagnosis, then the calls that connect the entry to the anchor.
    if let Some(effect) = downstream
        .iter()
        .find(|hop| hop.edge.operation == Some(DataOperation::Write))
    {
        if goal == EvidenceGoal::Write {
            result.reads.push(effect.edge.evidence.clone());
        }
    }
    result.reads.extend(diagnostic_sites);
    if let Some((_, hop)) = &branch {
        result.reads.push(Span {
            path: hop.node.span.path.clone(),
            start_line: hop.node.span.start_line,
            end_line: hop.node.span.start_line,
        });
    }
    if goal == EvidenceGoal::Write && result.confirmed_write {
        result.reads.extend(
            downstream
                .iter()
                .rev()
                .filter(|hop| hop.edge.kind == "call")
                .map(|hop| hop.edge.evidence.clone()),
        );
    }
    result
        .reads
        .extend(upstream.iter().rev().map(|hop| hop.edge.evidence.clone()));
    result.reads.extend(
        downstream
            .iter()
            .filter(|hop| hop.edge.kind != "database")
            .map(|hop| hop.edge.evidence.clone()),
    );
    Ok(result)
}
fn exact_target_is_explicit(candidates: &[RankedCandidate]) -> bool {
    candidates.first().is_some_and(|c| {
        c.reason
            .split('+')
            .any(|source| matches!(source, "exact" | "exact_symbol" | "exact_file"))
    })
}

fn context_read_spans(
    db: &Connection,
    candidates: &[RankedCandidate],
    chain: &EvidenceChain,
    query: &str,
    goal: EvidenceGoal,
) -> Result<Vec<Span>> {
    let Some(anchor) = candidates.first() else {
        return Ok(Vec::new());
    };
    let test = chain.test_span.clone().or_else(|| {
        candidates
            .iter()
            .find(|c| is_test_node(&c.node) && has_direct_evidence(c))
            .map(|c| (c.node.span.path.clone(), c.evidence_line))
    });
    let terms = tokens(query);
    let mut result = Vec::<Span>::new();
    let mut files = BTreeMap::<String, String>::new();
    let mut window = |path: &str,
                      line: u32,
                      before: u32,
                      span_lines: u32,
                      diagnostic: Option<&Span>|
     -> Result<()> {
        if !files.contains_key(path) {
            files.insert(
                path.to_string(),
                stored_file(db, path)?
                    .map(|(_, text, _)| text)
                    .unwrap_or_default(),
            );
        }
        let source = &files[path];
        let len = source.lines().count() as u32;
        if len == 0 || line == 0 {
            return Ok(());
        }
        let line = diagnostic
            .and_then(|span| {
                let behavior = diagnostic_terms(query);
                source
                    .lines()
                    .enumerate()
                    .skip(span.start_line.saturating_sub(1) as usize)
                    .take(span.end_line.saturating_sub(span.start_line) as usize + 1)
                    .filter_map(|(index, text)| {
                        let trimmed = text.trim();
                        if !(trimmed.starts_with("if ")
                            || trimmed.starts_with("if(")
                            || trimmed.contains("=>")
                            || trimmed.starts_with("match "))
                        {
                            return None;
                        }
                        let score = lexical_overlap(trimmed, &terms)
                            + 5 * usize::from(
                                behavior
                                    .iter()
                                    .any(|term| trimmed.to_lowercase().contains(term)),
                            );
                        (score >= 2).then_some((
                            score,
                            (index as u32 + 1).abs_diff(line),
                            index as u32 + 1,
                        ))
                    })
                    .max_by_key(|(score, distance, _)| (*score, std::cmp::Reverse(*distance)))
                    .map(|(_, _, line)| line)
            })
            .unwrap_or(line)
            .min(len);
        let start = line.saturating_sub(before).max(1);
        let end = start.saturating_add(span_lines).min(len);
        if result
            .iter()
            .any(|span| span.path == path && (span.start_line..=span.end_line).contains(&line))
        {
            return Ok(());
        }
        let mut span = Span {
            path: path.to_string(),
            start_line: start,
            end_line: end,
        };
        for prior in result.iter().filter(|prior| prior.path == path) {
            if prior.end_line < line {
                span.start_line = span.start_line.max(prior.end_line + 1);
            } else if prior.start_line > line {
                span.end_line = span.end_line.min(prior.start_line - 1);
            }
        }
        if result.len() < 4 {
            result.push(span);
        }
        Ok(())
    };
    let anchor_extent = anchor
        .node
        .span
        .end_line
        .saturating_sub(anchor.node.span.start_line);
    let primary_window_span = if anchor_extent > 80 { 47 } else { 24 };
    window(
        &anchor.node.span.path,
        anchor.evidence_line,
        6,
        primary_window_span,
        (goal == EvidenceGoal::Diagnose).then_some(&anchor.node.span),
    )?;
    if let Some((path, line)) = test {
        let test_span_lines = if anchor_extent > 80 { 35 } else { 24 };
        window(&path, line, 2, test_span_lines, None)?;
    }
    for evidence in &chain.reads {
        window(&evidence.path, evidence.start_line, 4, 24, None)?;
    }
    Ok(result)
}

fn strip_quoted_literals(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_quote = false;
    let mut prev_escape = false;
    for ch in line.chars() {
        if ch == '"' && !prev_escape {
            in_quote = !in_quote;
            out.push(' ');
            continue;
        }
        prev_escape = in_quote && ch == '\\' && !prev_escape;
        if !in_quote {
            out.push(ch);
        }
    }
    out
}

fn select_best_test_candidate(
    db: &Connection,
    pool: &[RankedCandidate],
    anchor: &Node,
    scope_paths: &[String],
    query: &str,
    goal: EvidenceGoal,
) -> Result<Option<(RankedCandidate, u32)>> {
    let terms = navigation_terms(&tokens(query));
    let diagnostic = diagnostic_terms(query);
    let mut combined: Vec<RankedCandidate> = pool.to_vec();

    // Also include tests in the repository whose FTS body directly mentions `anchor.name`
    let anchor_words = tokens(&anchor.name);
    let anchor_fts = anchor_words
        .iter()
        .take(5)
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" AND ");
    if !anchor_fts.is_empty() {
        if let Ok(mut stmt) = db.prepare_cached(
            "SELECT DISTINCT path, line FROM text_search WHERE text_search MATCH ?1 LIMIT 40",
        ) {
            if let Ok(rows) = stmt.query_map([anchor_fts], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
            }) {
                let mut span_stmt = db.prepare_cached(
                    "SELECT data FROM nodes
                     WHERE path = ?1 AND kind != 'file' AND start_line <= ?2 AND end_line >= ?2
                     ORDER BY (end_line - start_line) ASC LIMIT 1",
                )?;
                for (path, line) in rows.flatten() {
                    if !frameworks_like_test(&path) || !path_in_scope(&path, scope_paths) {
                        continue;
                    }
                    if let Ok(Some(node)) = span_stmt
                        .query_row(params![path, line], row_json::<Node>)
                        .optional()
                    {
                        if !combined.iter().any(|c| c.node.id == node.id) {
                            combined.push(RankedCandidate {
                                evidence_line: line,
                                lexical_terms: 2,
                                node,
                                score: 0.55,
                                reason: "bm25".into(),
                            });
                        }
                    }
                }
            }
        }
    }

    let mut best: Option<(i32, RankedCandidate, u32)> = None;
    let mut file_cache: BTreeMap<String, String> = BTreeMap::new();

    for candidate in &combined {
        if !is_test_node(&candidate.node)
            || candidate.node.kind == "file"
            || !has_direct_evidence(candidate)
        {
            continue;
        }
        let path = &candidate.node.span.path;
        if !file_cache.contains_key(path) {
            file_cache.insert(
                path.clone(),
                stored_file(db, path)?
                    .map(|(_, text, _)| text)
                    .unwrap_or_default(),
            );
        }
        let text = &file_cache[path];
        let body = slice(
            text,
            candidate.node.span.start_line,
            candidate.node.span.end_line,
        )
        .0;

        let code_only_lines: Vec<String> = body.lines().map(strip_quoted_literals).collect();
        let code_body = code_only_lines.join("\n");
        let calls_anchor = code_body.contains(&anchor.name);
        let mutates_disk_or_state = code_body.contains("fs::write")
            || code_body.contains("write_all")
            || code_body.contains(".update")
            || code_body.contains(".create");

        let mut best_assert_line = candidate.evidence_line;
        let mut best_assert_score = 0i32;
        for (offset, code_line) in code_only_lines.iter().enumerate() {
            let lower = code_line.to_lowercase();
            if lower.contains("assert") || lower.contains("expect") {
                let end_idx = (offset + 4).min(code_only_lines.len());
                let block = code_only_lines[offset..end_idx].join(" ").to_lowercase();
                let diag_hit = i32::from(diagnostic.iter().any(|t| block.contains(t)));
                let term_hit = specific_lexical_score(&block, &terms);
                let line_sc = 55 * diag_hit + term_hit;
                if line_sc > best_assert_score {
                    best_assert_score = line_sc;
                    best_assert_line = candidate.node.span.start_line + offset as u32;
                }
            }
        }

        let score = (candidate.score * 20.0) as i32
            + if calls_anchor { 55 } else { -25 }
            + if goal == EvidenceGoal::Diagnose && mutates_disk_or_state {
                18
            } else {
                0
            }
            + test_evidence_score(&code_body, goal, diagnostic) / 2
            + best_assert_score
            + specific_lexical_score(&candidate.node.name, &terms);

        if best.as_ref().is_none_or(|(b_sc, _, _)| score > *b_sc) {
            best = Some((score, candidate.clone(), best_assert_line));
        }
    }

    Ok(best
        .filter(|(score, _, _)| *score >= 25)
        .map(|(_, cand, line)| (cand, line)))
}

fn add_test_candidate(chain: &mut EvidenceChain, candidate: &RankedCandidate, line: u32) {
    let node = &candidate.node;
    let path = node.span.path.clone();
    chain
        .lines
        .push(format!("~ test {path}:{line} {} [candidate]", node.name));
    chain.files.push((path.clone(), node.language.clone()));
    chain.test_span = Some((path, line));
}

fn referenced_files(pack: &ContextPack) -> BTreeSet<String> {
    pack.items
        .iter()
        .flat_map(|item| std::iter::once(&item.node.span.path).chain(&item.relation_files))
        .chain(pack.chain_files.iter().map(|(path, _)| path))
        .chain(pack.read_spans.iter().map(|span| &span.path))
        .cloned()
        .collect()
}

fn chain_test_coordinate(pack: &ContextPack) -> Option<(&str, u32)> {
    let test = pack
        .chain
        .iter()
        .find_map(|line| line.strip_prefix("~ test "))?;
    pack.chain_files.iter().find_map(|(path, _)| {
        let line = test
            .strip_prefix(path.as_str())?
            .strip_prefix(':')?
            .split_once(' ')?
            .0;
        Some((path.as_str(), line.parse().ok()?))
    })
}

fn span_coordinate(span: &Span) -> String {
    format!("{}:{}-{}", span.path, span.start_line, span.end_line)
}

fn note_fingerprint(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

fn memory_fingerprint(hit: &memory::MemoryHit) -> String {
    note_fingerprint(&format!(
        "{:?}",
        (&hit.entry.id, hit.entry.updated_at, &hit.stale_anchors)
    ))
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
        .map(|item| {
            pack.read_spans
                .first()
                .filter(|span| span.path == item.node.span.path)
                .unwrap_or(&item.node.span)
        })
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

    // A compact L2 chain and its test take priority over secondary results.
    let compact_chain = pack.level == "L2"
        && !pack.chain.is_empty()
        && !has_flow_markers(query)
        && pack
            .items
            .first()
            .is_some_and(|item| item.match_source != "exact_symbol");
    let focus_limit = if compact_chain { 1 } else { 3 };
    while pack.items.len() > focus_limit && cur > max_tokens {
        let fallback_test =
            if compact_chain && !pack.chain.iter().any(|line| line.starts_with("~ test ")) {
                pack.items.iter().position(|item| is_test_node(&item.node))
            } else {
                None
            };
        let Some(index) = (1..pack.items.len())
            .rev()
            .find(|index| Some(*index) != fallback_test)
        else {
            break;
        };
        pack.items.remove(index);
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
    if compact_chain && cur > max_tokens && chain_test_coordinate(pack).is_some() {
        pack.chain.retain(|line| line.starts_with("~ test "));
        if let Some((test, _)) = chain_test_coordinate(pack) {
            let test = test.to_owned();
            pack.chain_files.retain(|(path, _)| *path == test);
        }
        cur = measure(pack);
    }
    while pack.read_spans.len() > 1 && cur > max_tokens {
        pack.read_spans.pop();
        cur = measure(pack);
    }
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
    hash.update(&item.node.span.start_line.to_le_bytes());
    hash.update(&item.node.span.end_line.to_le_bytes());
    hash.update(&item.evidence_line.to_le_bytes());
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

/// In-memory delivery history for one canonical project in a live MCP server.
#[derive(Default)]
pub struct ContextSession {
    index_identity: Option<(u64, Option<SystemTime>)>,
    state: Option<delta::SessionState>,
}

enum ContextSessionMode<'a> {
    Stateless,
    Explicit(&'a str),
    Automatic(&'a mut ContextSession),
}

impl ContextSessionMode<'_> {
    fn previous(
        &mut self,
        root: &Path,
        db: &Connection,
        rev: &Change,
    ) -> Result<Option<delta::SessionState>> {
        match self {
            Self::Stateless => Ok(None),
            Self::Explicit(id) => Ok(delta::get_session(root, id).ok().flatten()),
            Self::Automatic(session) => {
                let started_at = db.query_row(
                    "SELECT indexed_at FROM revisions ORDER BY revision LIMIT 1",
                    [],
                    |row| row.get(0),
                )?;
                let created = std::fs::metadata(index_dir(root).join("index.db"))
                    .and_then(|metadata| metadata.created())
                    .ok();
                let identity = (started_at, created);
                if session.index_identity != Some(identity)
                    || session
                        .state
                        .as_ref()
                        .is_some_and(|state| state.last_revision > rev.revision)
                {
                    session.state = None;
                    session.index_identity = Some(identity);
                }
                Ok(session.state.clone())
            }
        }
    }

    fn remember(
        &mut self,
        root: &Path,
        pack: &ContextPack,
        query_key: String,
        detail_key: &str,
        since_rev: Option<u64>,
        extra_files: BTreeSet<String>,
    ) {
        if matches!(self, Self::Stateless) || pack.budget_exhausted {
            return;
        }
        let delivered_ids: Vec<_> = pack.items.iter().map(|item| item.node.id.clone()).collect();
        let delivered_hashes = pack
            .items
            .iter()
            .filter(|item| {
                !pack.stale
                    && !pack.compact_coords_only
                    && !item.seen_unchanged
                    && (!pack.omit_docs || !item.node.metadata.contains_key("doc"))
            })
            .map(|item| (item.node.id.clone(), focus_fingerprint(item, detail_key)))
            .collect();
        let delivered_notes: BTreeSet<_> = pack
            .conventions
            .iter()
            .take(6)
            .map(|rule| note_fingerprint(rule))
            .chain(pack.memories.iter().map(memory_fingerprint))
            .collect();
        let last_context = (!pack.stale && since_rev.is_none() && pack.compact_target.is_none())
            .then(|| {
                let mut files = referenced_files(pack);
                files.extend(extra_files);
                let fallback = pack.items.iter().map(|item| &item.node.span).take(4);
                let mut top_spans: Vec<_> = if pack.read_spans.is_empty() {
                    fallback.map(span_coordinate).collect()
                } else {
                    pack.read_spans.iter().map(span_coordinate).collect()
                };
                if let Some((path, line)) = chain_test_coordinate(pack) {
                    let already_covered = pack
                        .read_spans
                        .iter()
                        .chain(pack.items.iter().take(1).map(|i| &i.node.span))
                        .any(|span| {
                            span.path == path && (span.start_line..=span.end_line).contains(&line)
                        });
                    if !already_covered {
                        top_spans.insert(1.min(top_spans.len()), format!("{path}:{line}"));
                    }
                }
                delta::DeliveredContext {
                    query_key,
                    top_spans,
                    files,
                    used_tokens: pack.used_tokens,
                }
            });
        match self {
            Self::Stateless => (),
            Self::Explicit(id) => {
                let _ = delta::record_session_context(
                    root,
                    id,
                    id,
                    pack.revision,
                    &delivered_ids,
                    &delivered_hashes,
                    last_context,
                    delivered_notes,
                );
            }
            Self::Automatic(session) => session
                .state
                .get_or_insert_with(Default::default)
                .record_delivery(
                    pack.revision,
                    &delivered_ids,
                    &delivered_hashes,
                    last_context,
                    delivered_notes,
                ),
        }
    }
}

impl ContextSession {
    pub fn build_context_pack(
        &mut self,
        root: &Path,
        query: &str,
        level: ContextLevel,
        max_tokens: usize,
        since_rev: Option<u64>,
        scope_paths: &[String],
    ) -> Result<ContextPack> {
        build_context(
            root,
            query,
            level,
            max_tokens,
            ContextSessionMode::Automatic(self),
            since_rev,
            scope_paths,
        )
    }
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

fn build_context(
    root: &Path,
    query: &str,
    level: ContextLevel,
    max_tokens: usize,
    mut session: ContextSessionMode<'_>,
    since_rev: Option<u64>,
    scope_paths: &[String],
) -> Result<ContextPack> {
    let db = database(root)?;
    let rev = index::last_change(&db)?.context("Index is not ready")?;
    let max_tokens = max_tokens.min(100_000);
    let detail_key =
        serde_json::to_string(&("context-v9", level.as_str(), max_tokens, scope_paths))?;
    let query_key = serde_json::to_string(&(&detail_key, query.trim()))?;

    let prev_session = session.previous(root, &db, &rev)?;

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
                    return Ok(repeat_pack);
                }
            }
        }
    }

    // Check SQLite query cache when session-specific state isn't requested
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
                    &cached_pack,
                    query_key,
                    &detail_key,
                    since_rev,
                    BTreeSet::new(),
                );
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
                    seen_notes.is_none_or(|seen| !seen.contains(&note_fingerprint(rule)))
                })
                .collect()
        })
        .unwrap_or_default();
    let unseen_memories = |anchors: &[String]| {
        let mut hits =
            memory::search_memory(root, Some(&db), query, anchors, 3).unwrap_or_default();
        hits.retain(|hit| seen_notes.is_none_or(|seen| !seen.contains(&memory_fingerprint(hit))));
        hits
    };

    // Auto-delta if session previously observed an older revision
    // Delta reports describe the whole project. A scoped source query must not attach one.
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
        session.remember(root, &pack, query_key, &detail_key, since_rev, entry_files);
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
    let candidate_affinity: BTreeMap<String, i32> = candidates
        .iter()
        .filter(|c| {
            c.score >= 0.45
                && !matches!(c.node.kind.as_str(), "file" | "module")
                && !is_test_node(&c.node)
        })
        .map(|c| (c.node.id.clone(), ((c.score * 22.0) as i32).max(6)))
        .collect();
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
            let evidence = build_evidence_chain(
                &db,
                &candidate.node,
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
    let read_spans = if level == ContextLevel::L2 && !small_repo {
        context_read_spans(&db, &candidates, &chain, query, goal)?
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
        let (relations, relation_files) = if level.includes_graph()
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
            evidence_line: cand.evidence_line,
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

    session.remember(
        root,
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
