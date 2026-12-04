use crate::query;
use anyhow::Result;
use atlas_contract::{Confidence, Edge, Node, Reference};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{BTreeSet, VecDeque};

/// Common stdlib / boilerplate receiver methods that add zero value in `unresolved` reports.
const STDLIB_NOISE: &[&str] = &[
    "log",
    "info",
    "warn",
    "error",
    "debug",
    "trace",
    "println",
    "eprintln",
    "format",
    "print",
    "len",
    "is_empty",
    "push",
    "pop",
    "map",
    "filter",
    "flat_map",
    "filter_map",
    "collect",
    "iter",
    "into_iter",
    "clone",
    "to_string",
    "to_owned",
    "as_str",
    "as_ref",
    "unwrap",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "expect",
    "ok",
    "err",
    "some",
    "none",
    "and_then",
    "or_else",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "trim",
    "split",
    "join",
    "replace",
    "contains",
    "starts_with",
    "ends_with",
    "to_lowercase",
    "to_uppercase",
    "slice",
    "forEach",
    "reduce",
    "find",
    "some",
    "every",
    "includes",
    "stringify",
    "parse",
    "then",
    "catch",
    "finally",
    "append",
    "extend",
    "get",
    "set",
    "insert",
    "remove",
    "keys",
    "values",
    "items",
    "entries",
];

pub fn is_meaningful_unresolved(reference: &Reference) -> bool {
    let tail = reference
        .query
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(reference.query.as_str())
        .trim();
    if tail.len() < 3 || STDLIB_NOISE.contains(&tail) {
        return false;
    }
    !reference.query.starts_with("console.")
        && !reference.query.starts_with("Math.")
        && !reference.query.starts_with("Object.")
        && !reference.query.starts_with("Array.")
        && !reference.query.starts_with("JSON.")
        && !reference.query.starts_with("Promise.")
}

#[derive(Clone, Debug, Serialize)]
pub struct FlowStep {
    pub depth: usize,
    pub from_id: String,
    pub from_label: String,
    pub to_node: Node,
    pub edge_kind: String,
    pub confidence: Confidence,
    pub evidence_path: String,
    pub evidence_line: u32,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct FlowSlice {
    pub root: Node,
    pub incoming_callers: Vec<FlowStep>,
    pub forward_steps: Vec<FlowStep>,
    pub dynamic_boundaries: Vec<Reference>,
    pub related_tests: Vec<Node>,
    pub env_vars: Vec<String>,
}

/// Reconstructs an ordered Application Logic / Feature Flow slice starting from `target`
/// (e.g., an HTTP route, UI action, Tauri command, service function, or DB model).
pub fn trace_feature_flow(
    db: &Connection,
    root_node: Node,
    max_depth: usize,
    max_steps: usize,
) -> Result<FlowSlice> {
    let max_depth = max_depth.clamp(1, 5);
    let max_steps = max_steps.clamp(4, 80);
    let flow_kinds = &[
        "entry_point",
        "route",
        "api_client",
        "call",
        "dataflow",
        "database",
        "references",
    ];

    // 1. Immediate upstream callers / triggers (1 hop upstream so agent sees how entry is reached)
    let mut incoming_callers = Vec::new();
    let upstream_edges = query::direct_edges_pub(
        db,
        &root_node.id,
        true,
        false,
        &["route", "api_client", "entry_point", "call"],
        None,
        10,
    )?;
    for edge in upstream_edges {
        if let Some(caller) = query::node_by_id_pub(db, &edge.source)? {
            incoming_callers.push(FlowStep {
                depth: 1,
                from_id: caller.id.clone(),
                from_label: format!("{}:{}", caller.span.path, caller.name),
                to_node: caller,
                edge_kind: edge.kind,
                confidence: edge.confidence,
                evidence_path: edge.evidence.path,
                evidence_line: edge.evidence.start_line,
                reason: edge.reason,
            });
        }
    }

    // 2. Directed BFS forward execution chain (Entry -> Middleware/Service -> Callees -> DB/External)
    let mut forward_steps = Vec::new();
    let mut visited = BTreeSet::new();
    visited.insert(root_node.id.clone());
    let mut queue = VecDeque::new();

    if root_node.kind == "file" {
        for sym in query::nodes_in_file_pub(db, &root_node.span.path, 15)? {
            visited.insert(sym.id.clone());
            queue.push_back((sym, 0usize));
        }
    } else {
        queue.push_back((root_node.clone(), 0usize));
    }

    let mut visited_files = BTreeSet::new();
    visited_files.insert(root_node.span.path.clone());

    while let Some((current, depth)) = queue.pop_front() {
        if depth >= max_depth || forward_steps.len() >= max_steps {
            break;
        }
        let edges = query::direct_edges_pub(db, &current.id, false, true, flow_kinds, None, 16)?;
        for edge in edges {
            if forward_steps.len() >= max_steps {
                break;
            }
            let Some(next_node) = query::node_by_id_pub(db, &edge.target)? else {
                continue;
            };
            if next_node.kind == "file" || next_node.kind == "module" {
                continue;
            }
            visited_files.insert(next_node.span.path.clone());
            let first_visit = visited.insert(next_node.id.clone());
            forward_steps.push(FlowStep {
                depth: depth + 1,
                from_id: current.id.clone(),
                from_label: current.name.clone(),
                to_node: next_node.clone(),
                edge_kind: edge.kind,
                confidence: edge.confidence,
                evidence_path: edge.evidence.path,
                evidence_line: edge.evidence.start_line,
                reason: edge.reason,
            });
            if first_visit {
                queue.push_back((next_node, depth + 1));
            }
        }
    }

    // 3. Meaningful dynamic / unresolved boundaries along visited nodes
    let mut dynamic_boundaries = Vec::new();
    let mut stmt =
        db.prepare_cached("SELECT data FROM unresolved WHERE source = ?1 ORDER BY rowid LIMIT 12")?;
    for node_id in &visited {
        if dynamic_boundaries.len() >= 12 {
            break;
        }
        let rows = stmt.query_map(params![node_id], query::row_json_pub::<Reference>)?;
        for row in rows {
            let reference = row?;
            if is_meaningful_unresolved(&reference) {
                dynamic_boundaries.push(reference);
                if dynamic_boundaries.len() >= 12 {
                    break;
                }
            }
        }
    }

    // 4. Connected tests covering any symbol in the slice
    let mut related_tests = Vec::new();
    let mut seen_tests = BTreeSet::new();
    for node_id in visited.iter().take(12) {
        let test_edges: Vec<Edge> =
            query::direct_edges_pub(db, node_id, true, true, &["test"], None, 6)?;
        for te in test_edges {
            let candidate_id = if te.source == *node_id {
                &te.target
            } else {
                &te.source
            };
            if seen_tests.insert(candidate_id.clone()) {
                if let Some(mut tnode) = query::node_by_id_pub(db, candidate_id)? {
                    if tnode.kind == "file" && te.evidence.start_line > 1 {
                        tnode.span.start_line = te.evidence.start_line;
                        tnode.span.end_line = te.evidence.end_line.max(te.evidence.start_line);
                    }
                    related_tests.push(tnode);
                }
            }
        }
    }

    // 5. Required environment variables discovered across visited files
    let mut env_vars = BTreeSet::new();
    for file_path in &visited_files {
        let file_id = atlas_contract::file_id(file_path);
        if let Some(fnode) = query::node_by_id_pub(db, &file_id)? {
            if let Some(vars) = fnode.metadata.get("env_vars") {
                for v in vars.split(',').filter(|s| !s.is_empty()) {
                    env_vars.insert(v.to_string());
                }
            }
        }
    }

    Ok(FlowSlice {
        root: root_node,
        incoming_callers,
        forward_steps,
        dynamic_boundaries,
        related_tests,
        env_vars: env_vars.into_iter().collect(),
    })
}
