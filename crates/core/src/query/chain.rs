use super::{
    direct_edges, node_by_id, row_json,
    search::{
        diagnostic_guard_in_text, diagnostic_terms, frameworks_like_test, has_direct_evidence,
        is_supporting_node, is_test_node, is_tooling_node, lexical_overlap, navigation_terms,
        path_in_scope, searchable, tokens, RankedCandidate,
    },
    slice, stored_file,
};
use anyhow::Result;
use atlas_contract::{Confidence, DataOperation, Edge, Node, Span};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct EvidenceChain {
    pub(crate) lines: Vec<String>,
    pub(crate) files: Vec<(String, String)>,
    pub(crate) test_span: Option<(String, u32)>,
    pub(crate) reads: Vec<Span>,
    pub(crate) confirmed_write: bool,
    pub(crate) relevance: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvidenceGoal {
    Navigate,
    Write,
    Diagnose,
}

impl EvidenceGoal {
    pub(crate) fn from_query(query: &str) -> Self {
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

pub(crate) fn edge_signal_score(edge: &Edge, anchor: &Node, other: &Node, incoming: bool) -> i32 {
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

pub(crate) fn select_item_relations(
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

#[allow(clippy::too_many_arguments)]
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
        neighbors.sort_by_key(|hop| {
            if hop.edge.operation == Some(DataOperation::Write) {
                (false, hop.edge.evidence.start_line)
            } else {
                (true, 0)
            }
        });
    } else if goal == EvidenceGoal::Diagnose {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_evidence_chain(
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
    for hop in downstream.iter().filter(|hop| hop.edge.kind != "database") {
        result.reads.push(hop.edge.evidence.clone());
        result.reads.push(Span {
            path: hop.node.span.path.clone(),
            start_line: hop.node.span.start_line,
            end_line: hop.node.span.start_line,
        });
    }
    Ok(result)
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

pub(crate) fn exact_target_is_explicit(candidates: &[RankedCandidate]) -> bool {
    candidates.first().is_some_and(|c| {
        c.reason
            .split('+')
            .any(|source| matches!(source, "exact" | "exact_symbol" | "exact_file"))
    })
}

pub(super) mod navigation;
use navigation::navigation_window;

/// Computes AST-aligned `[read]` spans:
/// - Medium functions (`25..=45` lines) snap cleanly to exact AST `start_line..=end_line` so agents
///   never need a second turn to read cut-off function tails (`loadActor`, etc.).
/// - Small functions (`<= 24` lines) keep `<= 25`-line crisp windows.
/// - Large functions (`> 80` lines) get a 48-line primary window around the key guard/call site.
pub(crate) fn context_read_spans(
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
    let mut span_lookup = db.prepare_cached(
        "SELECT data FROM nodes
         WHERE path = ?1 AND kind NOT IN ('file', 'module', 'test')
           AND start_line <= ?2 AND end_line >= ?2
         ORDER BY (end_line - start_line) ASC LIMIT 1",
    )?;

    let mut window = |path: &str,
                      line: u32,
                      before: u32,
                      span_lines: u32,
                      allow_ast_snap: bool,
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

        // Snap medium functions (25..=45 lines) to exact AST start..=end so tails aren't cut in half!
        let (mut start, mut end) = if allow_ast_snap {
            if let Ok(Some(enclosing)) = span_lookup
                .query_row(params![path, line], row_json::<Node>)
                .optional()
            {
                let ext = enclosing
                    .span
                    .end_line
                    .saturating_sub(enclosing.span.start_line);
                if (24..=44).contains(&ext) {
                    (
                        enclosing.span.start_line.max(1),
                        enclosing.span.end_line.min(len),
                    )
                } else {
                    let s = line.saturating_sub(before).max(1);
                    (s, s.saturating_add(span_lines).min(len))
                }
            } else {
                let s = line.saturating_sub(before).max(1);
                (s, s.saturating_add(span_lines).min(len))
            }
        } else {
            let s = line.saturating_sub(before).max(1);
            (s, s.saturating_add(span_lines).min(len))
        };

        if result.is_empty()
            && goal == EvidenceGoal::Navigate
            && chain.reads.is_empty()
            && path == anchor.node.span.path
            && line == anchor.evidence_line
        {
            if let Some((a, b)) = navigation_window(source, candidates, query, start, end) {
                start = a;
                end = b;
            }
        }
        if result
            .iter()
            .any(|span| span.path == path && (span.start_line..=span.end_line).contains(&line))
        {
            return Ok(());
        }
        for prior in result.iter().filter(|prior| prior.path == path) {
            if prior.end_line < line {
                start = start.max(prior.end_line + 1);
            } else if prior.start_line > line {
                end = end.min(prior.start_line - 1);
            }
        }
        if start <= end && result.len() < 4 {
            result.push(Span {
                path: path.to_string(),
                start_line: start,
                end_line: end,
            });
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
        true,
        (goal == EvidenceGoal::Diagnose).then_some(&anchor.node.span),
    )?;
    if let Some((path, line)) = test {
        let test_span_lines = if anchor_extent > 80 { 35 } else { 24 };
        window(&path, line, 2, test_span_lines, false, None)?;
    }
    for evidence in chain.reads.iter().take(2) {
        window(&evidence.path, evidence.start_line, 4, 24, true, None)?;
    }
    for cand in candidates.iter().skip(1).take(2) {
        if !is_supporting_node(&cand.node)
            && !matches!(cand.node.kind.as_str(), "file" | "module" | "type")
            && cand.score >= 0.48
            && has_direct_evidence(cand)
        {
            window(&cand.node.span.path, cand.evidence_line, 4, 24, true, None)?;
        }
    }
    for evidence in chain.reads.iter().skip(2) {
        window(&evidence.path, evidence.start_line, 4, 24, true, None)?;
    }
    Ok(result)
}

/// Extracts 2-4 single-line micro-evidence `[proof]` statements directly from the indexed source
/// along the chain (key guard/mutation/call site + actual test `assert`/`expect` line, never repeating
/// the test declaration header).
fn load_proof_line(
    db: &Connection,
    file_cache: &mut BTreeMap<String, String>,
    path: &str,
    line_no: u32,
    scope_paths: &[String],
) -> Result<Option<String>> {
    if line_no == 0 || !path_in_scope(path, scope_paths) {
        return Ok(None);
    }
    if !file_cache.contains_key(path) {
        file_cache.insert(
            path.to_string(),
            stored_file(db, path)?
                .map(|(_, text, _)| text)
                .unwrap_or_default(),
        );
    }
    let text = &file_cache[path];
    let mut lines_iter = text.lines().skip(line_no.saturating_sub(1) as usize);
    let Some(first) = lines_iter.next() else {
        return Ok(None);
    };
    let mut clean = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if (clean.ends_with('(') || clean.ends_with('{')) && clean.len() < 24 {
        if let Some(second) = lines_iter.next() {
            let s2 = second.split_whitespace().collect::<Vec<_>>().join(" ");
            if !s2.is_empty() {
                clean = format!("{clean} {s2}");
            }
        }
    }
    if clean.is_empty()
        || matches!(clean.as_str(), "{" | "}" | "};" | ");")
        || clean.starts_with("//")
        || clean.starts_with("/*")
        || clean.starts_with('#')
        || is_next_test_declaration(&clean)
    {
        return Ok(None);
    }
    if clean.chars().count() > 108 {
        clean = format!("{}...", clean.chars().take(105).collect::<String>());
    }
    Ok(Some(clean))
}

pub(crate) fn extract_chain_proofs(
    db: &Connection,
    candidates: &[RankedCandidate],
    chain: &EvidenceChain,
    scope_paths: &[String],
) -> Result<Vec<String>> {
    if chain.lines.is_empty() && candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut file_cache: BTreeMap<String, String> = BTreeMap::new();
    let mut proofs = Vec::new();
    let mut seen_coords = BTreeSet::new();

    for span in chain.reads.iter().take(4) {
        if proofs.len() >= 3 {
            break;
        }
        if !seen_coords.insert((span.path.clone(), span.start_line)) {
            continue;
        }
        if let Some(code) = load_proof_line(
            db,
            &mut file_cache,
            &span.path,
            span.start_line,
            scope_paths,
        )? {
            proofs.push(format!("{}:{} {code}", span.path, span.start_line));
        }
    }

    if let Some((test_path, test_line)) = &chain.test_span {
        if path_in_scope(test_path, scope_paths) {
            if !file_cache.contains_key(test_path) {
                file_cache.insert(
                    test_path.clone(),
                    stored_file(db, test_path)?
                        .map(|(_, text, _)| text)
                        .unwrap_or_default(),
                );
            }
            let assert_lines: Vec<u32> = file_cache[test_path]
                .lines()
                .enumerate()
                .skip(test_line.saturating_sub(1) as usize)
                .take(26)
                .take_while(|(idx, raw)| {
                    *idx == test_line.saturating_sub(1) as usize || !is_next_test_declaration(raw)
                })
                .filter_map(|(idx, raw)| {
                    let trimmed = raw.trim();
                    ((trimmed.contains("assert") || trimmed.contains("expect("))
                        && !is_next_test_declaration(trimmed))
                    .then_some(idx as u32 + 1)
                })
                .collect();
            for ln in assert_lines {
                if let Some(clean) =
                    load_proof_line(db, &mut file_cache, test_path, ln, scope_paths)?
                {
                    if seen_coords.insert((test_path.clone(), ln)) {
                        proofs.push(format!("{test_path}:{ln} {clean}"));
                    }
                    break;
                }
            }
        }
    }

    Ok(proofs)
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

pub(crate) fn select_best_test_candidate(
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

pub(crate) fn add_test_candidate(
    chain: &mut EvidenceChain,
    candidate: &RankedCandidate,
    line: u32,
) {
    let node = &candidate.node;
    let path = node.span.path.clone();
    chain
        .lines
        .push(format!("~ test {path}:{line} {} [candidate]", node.name));
    chain.files.push((path.clone(), node.language.clone()));
    chain.test_span = Some((path, line));
}
