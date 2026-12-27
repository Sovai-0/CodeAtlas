use super::{direct_edges, escape_like, node_by_id, row_json};
use crate::{budget, memory, semantic};
use anyhow::Result;
use atlas_contract::{Confidence, Node};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone)]
pub(crate) struct RankedCandidate {
    pub(crate) node: Node,
    pub(crate) score: f64,
    pub(crate) reason: String,
    pub(crate) evidence_line: u32,
    pub(crate) lexical_terms: usize,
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

pub(crate) fn tokens(text: &str) -> Vec<String> {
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

pub(crate) fn navigation_terms(words: &[String]) -> Vec<String> {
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
        ("авториз", "auth"),
        ("токен", "token"),
        ("оплат", "pay"),
        ("заказ", "order"),
        ("польз", "user"),
        ("маршрут", "route"),
        ("роут", "route"),
        ("баз", "db"),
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
/// inflection suffixes while preserving root stems (`бронирования` -> `бронирован`, `сотрудником` -> `сотрудник`),
/// leaving ASCII/code identifiers intact.
pub(crate) fn fts_stem(word: &str) -> String {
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

pub(crate) fn path_in_scope(path: &str, scopes: &[String]) -> bool {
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

pub(crate) fn diagnostic_terms(query: &str) -> &'static [&'static str] {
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

pub(crate) fn diagnostic_guard_in_text(source: &str, terms: &[&str]) -> Option<usize> {
    if terms.is_empty() {
        return None;
    }
    source.lines().position(|line| {
        let line = line.trim().to_lowercase();
        (line.starts_with("if ") || line.starts_with("if(") || line.starts_with("match "))
            && terms.iter().any(|term| line.contains(term))
    })
}

pub(crate) fn lexical_overlap(text: &str, terms: &[String]) -> usize {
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

pub(crate) fn count_terms(text: &str, words: &[String]) -> usize {
    let text = text.to_lowercase();
    words
        .iter()
        .filter(|word| text.contains(word.as_str()))
        .count()
}

fn is_code_identifier_token(tok: &str) -> bool {
    tok.len() >= 4
        && (tok.contains('_')
            || (tok.chars().skip(1).any(char::is_uppercase) && tok.chars().any(char::is_lowercase)))
}

fn symbol_matches_query_word(name: &str, word: &str) -> bool {
    let parts: Vec<String> = searchable(name)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    if parts.iter().any(|p| p.starts_with(word)) {
        return true;
    }
    if word.len() >= 4 {
        for start in 0..parts.len() {
            let mut joined = String::new();
            for part in &parts[start..] {
                joined.push_str(part);
                if joined.len() >= word.len() {
                    if joined.starts_with(word) {
                        return true;
                    }
                    break;
                }
            }
        }
    }
    false
}

fn is_generic_file_stem(word: &str) -> bool {
    matches!(
        word,
        "index"
            | "mod"
            | "lib"
            | "main"
            | "app"
            | "types"
            | "type"
            | "utils"
            | "util"
            | "common"
            | "helpers"
            | "helper"
            | "route"
            | "page"
            | "layout"
            | "test"
            | "tests"
            | "spec"
            | "program"
            | "client"
            | "server"
            | "config"
            | "model"
            | "models"
            | "schema"
            | "schemas"
            | "errors"
            | "error"
    )
}

fn file_stem_equals(path: &str, word: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    let stem = leaf.split('.').next().unwrap_or(leaf);
    stem.eq_ignore_ascii_case(word)
}

fn is_low_signal_meta_word(word: &str) -> bool {
    word.chars().all(|c| c.is_ascii_digit())
        || matches!(
            word,
            "stage" | "step" | "phase" | "part" | "этап" | "шаг" | "часть"
        )
}

fn prioritize_lexical_words(words: &[String], raw_query: &str) -> Vec<String> {
    if words.len() <= 5 {
        return words
            .iter()
            .filter(|w| !w.chars().all(|c| c.is_ascii_digit()))
            .chain(
                words
                    .iter()
                    .filter(|w| w.chars().all(|c| c.is_ascii_digit())),
            )
            .cloned()
            .collect();
    }
    let mut ident_parts = BTreeSet::new();
    for raw in raw_query.split_whitespace() {
        let clean = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if is_code_identifier_token(clean) {
            for sub in searchable(clean).split(|c: char| !c.is_alphanumeric()) {
                if sub.len() >= 3 {
                    ident_parts.insert(sub.to_lowercase());
                }
            }
        }
    }
    let mut high = Vec::new();
    let mut normal = Vec::new();
    let mut low = Vec::new();
    for w in words {
        if is_low_signal_meta_word(w) {
            low.push(w.clone());
        } else if ident_parts.contains(w.as_str()) {
            high.push(w.clone());
        } else {
            normal.push(w.clone());
        }
    }
    high.into_iter().chain(normal).chain(low).collect()
}

// Map a described window transition onto identifiers already in the FTS index.
// A close operation alone is common in unrelated dialogs and file handlers.
fn hides_on_close(query: &str) -> bool {
    let has = |terms: &[&str]| terms.iter().any(|term| query.contains(term));
    has(&["window", "окн", "окош", "tray", "трей"])
        && has(&["clos", "закры"])
        && has(&[
            "hid",
            "minimiz",
            "tray",
            "трей",
            "скры",
            "пряч",
            "сворач",
            "сверн",
        ])
        && !query
            .split_whitespace()
            .any(|w| matches!(w, "don't" | "doesn't" | "not" | "не" | "without" | "без"))
}

fn close_handler(body: &str) -> Option<usize> {
    let mut lines = body.lines().enumerate();
    while let Some((index, text)) = lines.next() {
        let head = text.trim().to_lowercase();
        if !(head.contains("close") || head.contains("closing"))
            || !head.contains("window")
            || !head.contains('{')
            || head.starts_with("//")
        {
            continue;
        }
        let indent = text.len() - text.trim_start().len();
        for (_, line) in lines.clone() {
            if line.trim().is_empty() {
                continue;
            }
            if line.len() - line.trim_start().len() <= indent {
                break;
            }
            let line = line.trim().to_lowercase();
            if !line.starts_with("//") && (line.contains(" hide(") || line.contains(" minimize(")) {
                return Some(index);
            }
        }
    }
    None
}

fn prefer_setting(
    db: &Connection,
    query: &str,
    ranked: &mut [(f64, RankedCandidate)],
) -> Result<()> {
    use super::chain::navigation::{asks_default, asks_toggle, setter_write};
    let [(_, first), (_, second), ..] = ranked else {
        return Ok(());
    };
    if has_direct_evidence(first) || first.reason.contains("exact") {
        return Ok(());
    }
    let choice = if asks_default(query) {
        // A default and its corresponding setter must corroborate each other.
        ranked.iter().take(4).position(|(_, candidate)| {
            let Some(field) = candidate.node.name.strip_prefix("default_") else {
                return false;
            };
            candidate.reason.contains("sem")
                && ranked.iter().take(4).any(|(_, other)| {
                    other.node.name.strip_prefix("set_") == Some(field)
                        && other.reason.contains("sem")
                        && (other.score - candidate.score).abs() <= 0.10
                })
        })
    } else if first.node.language == "Rust"
        && asks_toggle(query)
        && first.node.name.starts_with("default_")
        && second.score >= 0.90
        && first.node.span.path == second.node.span.path
        && second.node.name.starts_with("set_")
        && !has_direct_evidence(second)
    {
        super::stored_file(db, &first.node.span.path)?
            .and_then(|(_, text, _)| setter_write(&text, first, second, query, 24).map(|_| 1))
    } else {
        None
    };
    if let Some(index) = choice.filter(|&i| i > 0) {
        // Retain every other candidate's relative order and the cutoff scores.
        for i in (1..=index).rev() {
            let (before, after) = ranked.split_at_mut(i);
            std::mem::swap(&mut before[i - 1].1, &mut after[0].1);
        }
        for (score, candidate) in &mut ranked[..=index] {
            candidate.score = *score;
        }
    }
    Ok(())
}

#[test]
fn ranking_prefers_confirmed_setting_changes_and_preserves_defaults() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE files(path,language,text,hash);
        INSERT INTO files VALUES('prefs.rs','Rust','fn default_alerts() -> bool { true }
fn set_alerts(active: bool) {
    cfg.alerts = active;
}', 'test');",
    )?;
    let hit = |name: &str, start, end, score| {
        (
            score,
            RankedCandidate {
                node: Node {
                    name: name.into(),
                    kind: "function".into(),
                    language: "Rust".into(),
                    span: atlas_contract::Span {
                        path: "prefs.rs".into(),
                        start_line: start,
                        end_line: end,
                    },
                    ..Default::default()
                },
                score,
                reason: "sem".into(),
                lexical_terms: 0,
                evidence_line: start,
            },
        )
    };
    let mut pair = [
        hit("default_alerts", 1, 1, 1.0),
        hit("set_alerts", 2, 4, 0.95),
    ];
    prefer_setting(&db, "disable alerts", &mut pair)?;
    assert_eq!(pair[0].1.node.name, "set_alerts");
    assert_eq!(pair[0].1.score, 1.0);
    prefer_setting(&db, "оповещения по умолчанию", &mut pair)?;
    assert_eq!(pair[0].1.node.name, "default_alerts");
    pair[0].1.reason = "exact".into();
    prefer_setting(&db, "disable alerts", &mut pair)?;
    assert_eq!(pair[0].1.node.name, "default_alerts");
    Ok(())
}

/// 5-Signal Reciprocal Rank Fusion (RRF) Hybrid Search:
/// 1) Indexed Exact & Prefix Symbol Match (+ inline snake_case / camelCase identifier boost)
/// 2) AST-Aware FTS5 BM25 Search
/// 3) Local Multilingual ONNX INT8 Embedding Similarity (`multilingual-e5-small`)
/// 4) 1-Hop Graph Neighbor Propagation
/// 5) Persistent Project Memory Anchor Boost
pub(crate) fn search_hybrid(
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
    let lexical_words = prioritize_lexical_words(&navigation_terms(&words), &normalized);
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

    // --- Signal 1: Indexed Exact & Prefix Symbol / Path Lookup ---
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

        // Exact identifier tokens inside multi-word queries (e.g. `atlas_context`, `cancelOrderByToken`, `acceptanceId`)
        let mut raw_identifiers: Vec<String> = Vec::new();
        let mut fallback_capitalized: Vec<String> = Vec::new();
        for tok in normalized.split_whitespace() {
            let clean = tok
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
                .to_string();
            if clean.len() < 4 {
                continue;
            }
            if is_code_identifier_token(&clean) {
                if !raw_identifiers
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&clean))
                {
                    raw_identifiers.push(clean);
                }
            } else if clean.chars().any(char::is_uppercase)
                && clean.chars().any(char::is_lowercase)
                && !fallback_capitalized
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&clean))
            {
                fallback_capitalized.push(clean);
            }
        }
        let code_ident_count = raw_identifiers.len();
        raw_identifiers.extend(fallback_capitalized);
        let mut matched_ident_nodes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        if !raw_identifiers.is_empty() {
            let mut ident_stmt = db.prepare_cached(
                r"SELECT data FROM nodes
                  WHERE name = ?1 COLLATE NOCASE
                    AND kind NOT IN ('file','module')
                  ORDER BY (kind = 'test') ASC, length(path), start_line LIMIT 6",
            )?;
            let mut ident_fts = db.prepare_cached(
                "SELECT node_id, path, line, body, bm25(text_search, 0, 0, 0, 5.0, 3.0, 1.0)
                 FROM text_search WHERE text_search MATCH ?1 ORDER BY 5 ASC LIMIT ?2",
            )?;
            let mut ident_span_lookup = db.prepare_cached(
                "SELECT data FROM nodes
                 WHERE path = ?1 AND (kind = 'file' OR (start_line <= ?2 AND end_line >= ?2))
                 ORDER BY (kind = 'file') ASC, (end_line - start_line) ASC LIMIT 1",
            )?;
            for (ident_idx, ident) in raw_identifiers.iter().take(8).enumerate() {
                let is_true_code_ident = ident_idx < code_ident_count;
                let ident_subs: BTreeSet<String> = searchable(ident)
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|s| !s.is_empty())
                    .map(str::to_lowercase)
                    .collect();
                let other_words: Vec<String> = lexical_words
                    .iter()
                    .filter(|w| !ident_subs.contains(w.as_str()))
                    .cloned()
                    .collect();
                let rows = ident_stmt.query_map(params![ident], row_json::<Node>)?;
                let mut matched_symbol = false;
                for (rank, row) in rows.enumerate() {
                    let node = row?;
                    if !path_in_scope(&node.span.path, scope_paths) {
                        continue;
                    }
                    matched_symbol = true;
                    matched_ident_nodes
                        .entry(node.id.clone())
                        .or_default()
                        .extend(ident_subs.iter().cloned());
                    let t_mult = if !test_requested && is_test_node(&node) {
                        0.30
                    } else {
                        1.0
                    };
                    let base_w = if other_words.len() >= 2
                        && lexical_overlap(
                            &format!("{} {}", node.name, node.span.path),
                            &other_words,
                        ) == 0
                    {
                        1.35
                    } else {
                        2.85
                    };
                    *rrf_scores.entry(node.id.clone()).or_default() +=
                        (base_w * t_mult) / (rrf_k + rank as f64 + 1.0);
                    sources.entry(node.id.clone()).or_default().insert("symbol");
                    line_hints
                        .entry(node.id.clone())
                        .or_insert(node.span.start_line);
                    node_cache.insert(node.id.clone(), node);
                }

                // Also resolve true camelCase / snake_case identifiers inside signatures, fields,
                // and function bodies (e.g. `acceptanceId` parameter inside `session.ts`) so long
                // multi-keyword queries never drown out exact code identifiers.
                if is_true_code_ident && !symbol_only {
                    let fts_phrase = format!("\"{}\"", ident.replace('"', "").replace('_', " "));
                    let ident_lower = ident.to_ascii_lowercase();
                    if let Ok(rows) = ident_fts.query_map(params![fts_phrase, 8usize], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, u32>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    }) {
                        let weight = if matched_symbol { 1.35 } else { 2.25 };
                        for (rank, hit) in rows.flatten().enumerate() {
                            let (nid, path, base_line, body) = hit;
                            if !path_in_scope(&path, scope_paths) {
                                continue;
                            }
                            let offset = if nid.starts_with("file:") {
                                body.lines()
                                    .position(|l| l.to_ascii_lowercase().contains(&ident_lower))
                                    .unwrap_or(0) as u32
                            } else {
                                0
                            };
                            let line = base_line + offset;
                            let node_opt = if !nid.starts_with("file:") {
                                if let Some(cached) = node_cache.get(&nid) {
                                    Some(cached.clone())
                                } else {
                                    node_by_id(db, &nid)?
                                }
                            } else {
                                ident_span_lookup
                                    .query_row(params![path, line], row_json::<Node>)
                                    .optional()?
                            };
                            let Some(node) = node_opt else {
                                continue;
                            };
                            if matched_ident_nodes
                                .get(&node.id)
                                .is_some_and(|subs| subs.is_superset(&ident_subs))
                            {
                                continue;
                            }
                            let t_mult = if !test_requested
                                && (is_test_node(&node) || frameworks_like_test(&node.span.path))
                            {
                                0.35
                            } else {
                                1.0
                            };
                            *rrf_scores.entry(node.id.clone()).or_default() +=
                                (weight * t_mult) / (rrf_k + rank as f64 + 1.0);
                            sources.entry(node.id.clone()).or_default().insert("symbol");
                            line_hints.entry(node.id.clone()).or_insert(line);
                            node_cache.insert(node.id.clone(), node);
                        }
                    }
                }
            }
        }

        // Per-word indexed symbol lookup (+ camelCase/subword boundary & filename-stem symbol lookup)
        let mut word_stmt = db.prepare_cached(
            r"SELECT data FROM nodes
              WHERE (name = ?1 COLLATE NOCASE OR name LIKE ?2 ESCAPE '\')
                AND kind NOT IN ('file','module')
              ORDER BY (name = ?1 COLLATE NOCASE) DESC, (kind = 'test') ASC, length(name), path LIMIT 10",
        )?;
        let mut subword_stmt = db.prepare_cached(
            r"SELECT data FROM nodes
              WHERE name LIKE ?1 ESCAPE '\'
                AND kind NOT IN ('file','module')
              ORDER BY (kind = 'test') ASC, length(name), path LIMIT 16",
        )?;
        let mut file_stem_stmt = db.prepare_cached(
            r"SELECT data FROM nodes
              WHERE (path LIKE ?1 ESCAPE '\' OR path LIKE ?2 ESCAPE '\')
                AND kind NOT IN ('file','module')
              ORDER BY start_line LIMIT 10",
        )?;
        for word in lexical_words.iter().take(14) {
            if word.chars().count() < 3 {
                continue;
            }
            let escaped = escape_like(word);
            let wp = format!("{escaped}%");
            let mut seen_word_ids = BTreeSet::new();
            let rows = word_stmt.query_map(params![word, wp], row_json::<Node>)?;
            for (rank, row) in rows.enumerate() {
                let node = row?;
                if !path_in_scope(&node.span.path, scope_paths)
                    || matched_ident_nodes
                        .get(&node.id)
                        .is_some_and(|subs| subs.contains(word.as_str()))
                {
                    continue;
                }
                seen_word_ids.insert(node.id.clone());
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

            if word.len() >= 4 && word.is_ascii() {
                let sub_pat = format!("%{escaped}%");
                let rows = subword_stmt.query_map(params![sub_pat], row_json::<Node>)?;
                let mut sub_rank = 0usize;
                for row in rows {
                    let node = row?;
                    if seen_word_ids.contains(&node.id)
                        || matched_ident_nodes
                            .get(&node.id)
                            .is_some_and(|subs| subs.contains(word.as_str()))
                        || !path_in_scope(&node.span.path, scope_paths)
                        || !symbol_matches_query_word(&node.name, word)
                    {
                        continue;
                    }
                    seen_word_ids.insert(node.id.clone());
                    let t_mult = if !test_requested
                        && (node.kind == "test" || frameworks_like_test(&node.span.path))
                    {
                        0.28
                    } else {
                        1.0
                    };
                    *rrf_scores.entry(node.id.clone()).or_default() +=
                        (0.92 * t_mult) / (rrf_k + sub_rank as f64 + 2.0);
                    sources.entry(node.id.clone()).or_default().insert("symbol");
                    line_hints
                        .entry(node.id.clone())
                        .or_insert(node.span.start_line);
                    node_cache.insert(node.id.clone(), node);
                    sub_rank += 1;
                    if sub_rank >= 8 {
                        break;
                    }
                }
            }

            if word.is_ascii() && !is_generic_file_stem(word) {
                let p_nested = format!("%/{escaped}.%");
                let p_root = format!("{escaped}.%");
                let rows = file_stem_stmt.query_map(params![p_nested, p_root], row_json::<Node>)?;
                let mut stem_rank = 0usize;
                for row in rows {
                    let node = row?;
                    if seen_word_ids.contains(&node.id)
                        || matched_ident_nodes
                            .get(&node.id)
                            .is_some_and(|subs| subs.contains(word.as_str()))
                        || !path_in_scope(&node.span.path, scope_paths)
                        || is_barrel_path(&node.span.path)
                        || (!test_requested && is_supporting_node(&node))
                        || !file_stem_equals(&node.span.path, word)
                    {
                        continue;
                    }
                    *rrf_scores.entry(node.id.clone()).or_default() +=
                        0.85 / (rrf_k + stem_rank as f64 + 2.0);
                    sources.entry(node.id.clone()).or_default().insert("symbol");
                    line_hints
                        .entry(node.id.clone())
                        .or_insert(node.span.start_line);
                    node_cache.insert(node.id.clone(), node);
                    stem_rank += 1;
                    if stem_rank >= 6 {
                        break;
                    }
                }
            }
        }
    }

    // --- Signal 2: AST-Aware FTS5 BM25 Search ---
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
        let and_query = active_stems
            .iter()
            .take(4)
            .map(|w| format!("\"{w}\"*"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let or_query = active_stems
            .iter()
            .take(16)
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
        if hides_on_close(&lower) && !sources.values().any(|s| s.contains("exact")) {
            // File chunks are inserted consecutively. Include the next chunk
            // for handlers crossing the boundary, never a different file.
            let mut stmt=db.prepare_cached(
                "SELECT a.path, a.line, a.body, b.body FROM text_search a
                 LEFT JOIN text_search b ON b.rowid=a.rowid+1 AND b.node_id=a.node_id AND b.line>a.line
                 WHERE a.body MATCH 'window* AND clos*' AND a.node_id LIKE 'file:%'
                 ORDER BY a.rank LIMIT ?1"
            )?;
            let rows = stmt.query_map([limit * 3], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (path, start, mut body, next) = row?;
                if !path_in_scope(&path, scope_paths) {
                    continue;
                }
                let count = body.lines().count();
                if let Some(next) = next {
                    body.push('\n');
                    body.push_str(&next);
                }
                let Some(offset) = close_handler(&body) else {
                    continue;
                };
                if offset >= count {
                    continue;
                }
                let line = start + offset as u32;
                let Some(node) = span_lookup
                    .query_row(params![path, line], row_json::<Node>)
                    .optional()?
                else {
                    continue;
                };
                if node.kind == "file" || is_supporting_node(&node) {
                    continue;
                }
                let id = node.id.clone();
                sources.entry(id.clone()).or_default().insert("event");
                line_hints.insert(id.clone(), line);
                lexical_terms.insert(id.clone(), 3);
                // One contribution per handler, regardless of overlapping FTS rows.
                let score = rrf_scores.entry(id.clone()).or_default();
                // All three terms are confirmed in one handler. Use the same
                // conjunction weight as a multi-term FTS hit below.
                *score = score.max(3.0 * 1.45 / (rrf_k + 1.0));
                node_cache.insert(id, node);
            }
        }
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
            if sources
                .get(&id)
                .is_some_and(|signals| signals.contains("event"))
            {
                continue;
            }
            *rrf_scores.entry(id.clone()).or_default() += contrib;
            sources.entry(id.clone()).or_default().insert("bm25");
            line_hints.insert(id.clone(), line);
            lexical_terms.insert(id, terms);
        }
    }

    // --- Signal 3: Bundled Local Multilingual ONNX Semantic Search ---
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

    // A whole name plus an independent module term can corroborate a lexical
    // hit that missed the graph cutoff. Do not propagate it to unrelated callers.
    if !symbol_only && !semantic_only && lexical_words.len() > 1 {
        for (id, score) in &mut rrf_scores {
            let Some(signals) = sources.get(id) else {
                continue;
            };
            if !signals.contains("symbol") || !signals.contains("bm25") || signals.contains("graph")
            {
                continue;
            }
            let Some(node) = node_cache.get(id) else {
                continue;
            };
            if !is_supporting_node(node)
                && lexical_words
                    .iter()
                    .any(|word| node.name.eq_ignore_ascii_case(word))
                && node.span.path.split(['/', '.', '_', '-']).any(|part| {
                    !node.name.eq_ignore_ascii_case(part)
                        && lexical_words
                            .iter()
                            .any(|other| part.eq_ignore_ascii_case(other))
                })
            {
                *score += (1.35 - 0.95) / (rrf_k + 2.0);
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
    let has_strong_lexical = lexical_terms.values().any(|&terms| terms >= 2);
    let mut files_with_symbols_stmt = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE path = ?1 AND kind NOT IN ('file', 'module') LIMIT 1)",
    )?;
    if implementation_first {
        for (id, score) in &mut rrf_scores {
            let sigs = sources.get(id);
            let is_exact = sigs.is_some_and(|signals| signals.contains("exact"));
            if is_exact {
                continue;
            }
            let lex_count = lexical_terms.get(id).copied().unwrap_or(0);
            let pure_sem = sigs.is_some_and(|s| s.len() == 1 && s.contains("sem"));
            if has_strong_lexical && pure_sem && lex_count == 0 {
                *score *= 0.38;
            }
            if let Some(node) = node_cache.get(id) {
                if is_supporting_node(node) {
                    *score *= 0.30;
                } else if matches!(node.kind.as_str(), "file" | "module") {
                    if is_barrel_path(&node.span.path) {
                        *score *= 0.24;
                    } else if node.kind == "file" && lex_count >= 2 {
                        let has_syms: bool = files_with_symbols_stmt
                            .query_row([&node.span.path], |r| r.get(0))
                            .unwrap_or(true);
                        *score *= if has_syms { 0.42 } else { 0.85 };
                    } else {
                        *score *= 0.42;
                    }
                } else if node.kind == "type"
                    && node.span.end_line <= node.span.start_line.saturating_add(2)
                {
                    *score *= 0.58;
                } else if node.kind == "method"
                    && node.span.end_line <= node.span.start_line.saturating_add(1)
                    && node
                        .metadata
                        .get("qualified_name")
                        .is_some_and(|q| q == &format!("{}.{}", node.name, node.name))
                {
                    *score *= 0.55;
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

    if !symbol_only && !semantic_only && !test_requested {
        prefer_setting(db, &lower, &mut ranked)?;
    }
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

pub(crate) fn frameworks_like_test(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or(&lower);
    lower.starts_with("tests/")
        || lower.starts_with("__tests__/")
        || lower.contains(".test.")
        || lower.contains(".spec.")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.contains("/e2e/")
        || lower.contains("/gametest/")
        || leaf.ends_with("_test.py")
        || leaf.ends_with("_test.go")
        || leaf.ends_with("test.java")
        || leaf.ends_with("tests.java")
        || leaf.ends_with("test.kt")
        || leaf.ends_with("test.cs")
        || leaf.ends_with("tests.cs")
        || leaf.starts_with("test_")
}

pub(crate) fn is_test_term(word: &str) -> bool {
    matches!(word, "test" | "tests" | "spec" | "specs") || word.starts_with("тест")
}

pub(crate) fn is_test_node(node: &Node) -> bool {
    node.kind == "test" || frameworks_like_test(&node.span.path)
}

pub(crate) fn is_tooling_node(node: &Node) -> bool {
    let path = &node.span.path;
    let first = path.split('/').next().unwrap_or_default();
    matches!(first, "scripts" | "benches" | "benchmarks")
        || path.contains("/benches/")
        || matches!(node.name.as_str(), "benchmark" | "run_benchmark")
}

pub(crate) fn is_barrel_path(path: &str) -> bool {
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

pub(crate) fn is_supporting_node(node: &Node) -> bool {
    is_test_node(node)
        || is_tooling_node(node)
        || is_prose_or_doc_path(&node.span.path, &node.language)
}

pub(crate) fn has_direct_evidence(candidate: &RankedCandidate) -> bool {
    let mut signals = candidate.reason.split('+');
    signals.any(|signal| matches!(signal, "exact" | "exact_symbol" | "symbol"))
        || candidate.lexical_terms >= 2
        || (candidate.lexical_terms == 1 && candidate.reason.contains("sem"))
}

pub(crate) fn asks_for_implementation(query: &str) -> bool {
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

pub(crate) fn asks_for_edit(query: &str) -> bool {
    let lower = query.to_lowercase();
    const EDIT_MARKERS: &[&str] = &[
        "refactor",
        "rename",
        "add field",
        "add param",
        "add argument",
        "change signature",
        "update signature",
        "remove ",
        "delete ",
        "modify ",
        "implement ",
        "рефактор",
        "переимен",
        "добавь",
        "добавить",
        "поменяй",
        "измени",
        "изменить",
        "удали",
        "удалить",
        "сигнатур",
    ];
    EDIT_MARKERS.iter().any(|m| lower.contains(m))
}

pub(crate) fn is_prose_or_doc_path(path: &str, language: &str) -> bool {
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

pub(crate) fn has_flow_markers(query: &str) -> bool {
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
