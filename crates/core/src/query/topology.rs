use super::{
    direct_edges, node_by_id, nodes_in_file, row_json,
    search::{frameworks_like_test, is_supporting_node, is_test_node, path_in_scope},
};
use crate::index;
use anyhow::Result;
use atlas_contract::{Confidence, DataOperation, Edge, Node};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
};

#[derive(Clone, Debug, Serialize)]
pub struct PathHop {
    pub from: Node,
    pub to: Node,
    pub edge_kind: String,
    pub direction: &'static str,
    pub confidence: Confidence,
    pub operation: Option<DataOperation>,
    pub evidence_path: String,
    pub evidence_line: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShortestPath {
    pub from: Node,
    pub to: Node,
    pub hops: Vec<PathHop>,
    pub total_cost: u32,
}

#[derive(Clone, Eq, PartialEq)]
struct State {
    cost: u32,
    steps: usize,
    node_id: String,
}

impl Ord for State {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .cmp(&self.cost)
            .then_with(|| other.steps.cmp(&self.steps))
            .then_with(|| other.node_id.cmp(&self.node_id))
    }
}

impl PartialOrd for State {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn edge_step_cost(edge: &Edge, forward: bool, other: &Node) -> u32 {
    let base = match edge.kind.as_str() {
        "route" | "entry_point" => 8,
        "call" | "api_client" | "database" => 10,
        "dataflow" => 13,
        "inherits" => 15,
        "references" => 22,
        "import" | "file_dependency" => 28,
        _ => 32,
    };
    let conf_penalty = if edge.confidence == Confidence::Inferred {
        5
    } else {
        0
    };
    let dir_penalty = if forward { 0 } else { 3 };
    let support_penalty = if is_test_node(other) || is_supporting_node(other) {
        24
    } else {
        0
    };
    base + conf_penalty + dir_penalty + support_penalty
}

/// Computes a weighted structural shortest path (Dijkstra) between `start_node` and `goal_node`
/// across call, route, API client, database, dataflow, and reference edges.
pub(crate) fn shortest_path_between(
    db: &Connection,
    start_node: &Node,
    goal_node: &Node,
    max_hops: usize,
    scope_paths: &[String],
) -> Result<Option<ShortestPath>> {
    let max_hops = max_hops.clamp(1, 8);
    let mut start_seeds = vec![start_node.clone()];
    if start_node.kind == "file" {
        start_seeds.extend(nodes_in_file(db, &start_node.span.path, 16)?);
    }
    let mut goal_ids = BTreeSet::from([goal_node.id.clone()]);
    if goal_node.kind == "file" {
        for sym in nodes_in_file(db, &goal_node.span.path, 24)? {
            goal_ids.insert(sym.id);
        }
    }

    if start_seeds.iter().any(|n| goal_ids.contains(&n.id)) {
        return Ok(Some(ShortestPath {
            from: start_node.clone(),
            to: goal_node.clone(),
            hops: Vec::new(),
            total_cost: 0,
        }));
    }

    let kinds = &[
        "route",
        "entry_point",
        "api_client",
        "call",
        "database",
        "dataflow",
        "inherits",
        "references",
    ];

    let mut dist: BTreeMap<String, u32> = BTreeMap::new();
    let mut prev: BTreeMap<String, (String, Edge, &'static str)> = BTreeMap::new();
    let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
    let mut heap = BinaryHeap::new();

    for seed in start_seeds {
        dist.insert(seed.id.clone(), 0);
        heap.push(State {
            cost: 0,
            steps: 0,
            node_id: seed.id.clone(),
        });
        nodes.insert(seed.id.clone(), seed);
    }
    nodes.insert(goal_node.id.clone(), goal_node.clone());

    let mut reached_goal: Option<(String, u32)> = None;
    let mut expansions = 0usize;

    while let Some(State {
        cost,
        steps,
        node_id,
    }) = heap.pop()
    {
        if goal_ids.contains(&node_id) {
            reached_goal = Some((node_id, cost));
            break;
        }
        if dist.get(&node_id).is_some_and(|best| cost > *best) {
            continue;
        }
        if steps >= max_hops || expansions >= 600 {
            continue;
        }
        expansions += 1;

        let edges = direct_edges(db, &node_id, true, true, kinds, None, 48)?;
        for edge in edges {
            let forward = edge.source == node_id;
            let next_id = if forward {
                edge.target.clone()
            } else {
                edge.source.clone()
            };
            if next_id == node_id {
                continue;
            }
            let next_node = if let Some(cached) = nodes.get(&next_id) {
                cached.clone()
            } else {
                let Some(loaded) = node_by_id(db, &next_id)? else {
                    continue;
                };
                nodes.insert(next_id.clone(), loaded.clone());
                loaded
            };
            if matches!(next_node.kind.as_str(), "file" | "module") && !goal_ids.contains(&next_id)
            {
                continue;
            }
            if !path_in_scope(&next_node.span.path, scope_paths)
                || !path_in_scope(&edge.evidence.path, scope_paths)
            {
                continue;
            }
            let step_cost = edge_step_cost(&edge, forward, &next_node);
            let next_cost = cost + step_cost;
            if dist.get(&next_id).is_none_or(|old| next_cost < *old) {
                dist.insert(next_id.clone(), next_cost);
                prev.insert(
                    next_id.clone(),
                    (node_id.clone(), edge, if forward { "->" } else { "<-" }),
                );
                heap.push(State {
                    cost: next_cost,
                    steps: steps + 1,
                    node_id: next_id,
                });
            }
        }
    }

    let Some((end_id, total_cost)) = reached_goal else {
        return Ok(None);
    };

    let mut hops = Vec::new();
    let mut cur = end_id;
    while let Some((parent_id, edge, direction)) = prev.remove(&cur) {
        let from_node = nodes
            .get(&parent_id)
            .cloned()
            .or_else(|| node_by_id(db, &parent_id).ok().flatten())
            .unwrap_or_else(|| start_node.clone());
        let to_node = nodes
            .get(&cur)
            .cloned()
            .or_else(|| node_by_id(db, &cur).ok().flatten())
            .unwrap_or_else(|| goal_node.clone());
        hops.push(PathHop {
            from: from_node,
            to: to_node,
            edge_kind: edge.kind,
            direction,
            confidence: edge.confidence,
            operation: edge.operation,
            evidence_path: edge.evidence.path,
            evidence_line: edge.evidence.start_line,
        });
        cur = parent_id;
    }
    hops.reverse();

    Ok(Some(ShortestPath {
        from: start_node.clone(),
        to: goal_node.clone(),
        hops,
        total_cost,
    }))
}

pub(crate) fn format_shortest_path_line(
    path: &ShortestPath,
) -> Option<(String, Vec<(String, String)>)> {
    if path.hops.is_empty() {
        return None;
    }
    let mut files = Vec::new();
    let mut segments = Vec::with_capacity(path.hops.len() + 1);
    let first = &path.hops[0].from;
    segments.push(format!(
        "{}:{} {}",
        first.span.path, first.span.start_line, first.name
    ));
    files.push((first.span.path.clone(), first.language.clone()));

    for hop in &path.hops {
        let inf = if hop.confidence == Confidence::Inferred {
            " ?inferred"
        } else {
            ""
        };
        let op = match hop.operation {
            Some(DataOperation::Write) => " write",
            Some(DataOperation::Read) => " read",
            None => "",
        };
        segments.push(format!(
            "{} (at {}:{}{inf}{op}) {}:{} {}",
            hop.direction,
            hop.evidence_path,
            hop.evidence_line,
            hop.to.span.path,
            hop.to.span.start_line,
            hop.to.name
        ));
        files.push((hop.to.span.path.clone(), hop.to.language.clone()));
        files.push((hop.evidence_path.clone(), String::new()));
    }
    Ok::<_, ()>((segments.join(" "), files)).ok()
}

/// Computes architectural hubs ("God Nodes") and functional subsystem clusters for `L0` maps.
pub(crate) fn compute_l0_topology(
    db: &Connection,
    scope_paths: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    // 1. Central architectural hubs ("God Nodes") ranked by distinct non-test incoming callers
    let mut hub_stmt = db.prepare_cached(
        "SELECT nodes.data, COUNT(DISTINCT edges.source) AS callers
         FROM edges
         JOIN nodes ON nodes.id = edges.target
         WHERE edges.kind IN ('call', 'route', 'api_client', 'database')
           AND edges.evidence_path NOT LIKE '%.test.%'
           AND edges.evidence_path NOT LIKE '%.spec.%'
           AND nodes.kind NOT IN ('file', 'module', 'test', 'external_dependency')
         GROUP BY edges.target
         HAVING callers >= 3
         ORDER BY callers DESC, nodes.path, nodes.start_line
         LIMIT 24",
    )?;
    let hub_rows = hub_stmt.query_map([], |r| Ok((row_json::<Node>(r)?, r.get::<_, usize>(1)?)))?;
    let mut hubs = Vec::new();
    let mut top_hub_by_module: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in hub_rows {
        let (node, callers) = row?;
        if !path_in_scope(&node.span.path, scope_paths) || is_supporting_node(&node) {
            continue;
        }
        let mod_name = index::module_for(&node.span.path).to_string();
        let entry = top_hub_by_module.entry(mod_name).or_default();
        if entry.len() < 3 {
            entry.push(node.name.clone());
        }
        if hubs.len() < 6 {
            hubs.push(format!(
                "{} ({}:{}, {callers} callers)",
                node.name, node.span.path, node.span.start_line
            ));
        }
    }

    // 2. Subsystem clusters via label propagation / strongest module dependency coupling
    let mut mod_stmt = db.prepare_cached(
        "SELECT m1.name, m2.name, COUNT(*) AS weight
         FROM edges
         JOIN nodes m1 ON m1.id = edges.source AND m1.kind = 'module'
         JOIN nodes m2 ON m2.id = edges.target AND m2.kind = 'module'
         WHERE edges.kind = 'module_dependency'
         GROUP BY m1.name, m2.name
         ORDER BY weight DESC, m1.name, m2.name
         LIMIT 40",
    )?;
    let mut mod_links: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Ok(rows) = mod_stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, usize>(2)?,
        ))
    }) {
        for (src, dst, _) in rows.flatten() {
            if !path_in_scope(&src, scope_paths) || !path_in_scope(&dst, scope_paths) {
                continue;
            }
            let list = mod_links.entry(src).or_default();
            if list.len() < 2 && !list.contains(&dst) {
                list.push(dst);
            }
        }
    }

    let mut file_counts_stmt = db.prepare_cached("SELECT path FROM files ORDER BY path")?;
    let mut mod_file_counts: BTreeMap<String, usize> = BTreeMap::new();
    for row in file_counts_stmt.query_map([], |r| r.get::<_, String>(0))? {
        let p = row?;
        if !path_in_scope(&p, scope_paths) || frameworks_like_test(&p) {
            continue;
        }
        let m = index::module_for(&p).to_string();
        *mod_file_counts.entry(m).or_default() += 1;
    }
    let mut ranked_mods: Vec<(String, usize)> = mod_file_counts.into_iter().collect();
    ranked_mods.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    let mut subsystems = Vec::new();
    for (m, count) in ranked_mods.into_iter().take(8) {
        let mut desc = format!("{m} ({count} files");
        if let Some(syms) = top_hub_by_module.get(&m).filter(|s| !s.is_empty()) {
            desc.push_str(&format!(": {}", syms.join(", ")));
        }
        desc.push(')');
        if let Some(deps) = mod_links.get(&m).filter(|d| !d.is_empty()) {
            desc.push_str(&format!(" -> {}", deps.join(", ")));
        }
        subsystems.push(desc);
    }

    Ok((subsystems, hubs))
}

/// Counts distinct non-test callers of `node` (for `[hub:N]` blast-radius badge & edit-impact callers).
pub(crate) fn caller_impact_info(
    db: &Connection,
    node: &Node,
    scope_paths: &[String],
    include_samples: bool,
) -> Result<(usize, Vec<(String, String)>)> {
    if matches!(node.kind.as_str(), "file" | "module" | "test") {
        return Ok((0, Vec::new()));
    }
    let edges = direct_edges(
        db,
        &node.id,
        true,
        false,
        &["call", "route", "api_client"],
        None,
        36,
    )?;
    let mut seen_callers = BTreeSet::new();
    let mut samples = Vec::new();
    for edge in edges {
        if frameworks_like_test(&edge.evidence.path)
            || !path_in_scope(&edge.evidence.path, scope_paths)
        {
            continue;
        }
        let Some(caller) = node_by_id(db, &edge.source)? else {
            continue;
        };
        if is_test_node(&caller)
            || matches!(caller.kind.as_str(), "file" | "module")
            || !path_in_scope(&caller.span.path, scope_paths)
        {
            continue;
        }
        if !seen_callers.insert(caller.id.clone()) {
            continue;
        }
        if include_samples && samples.len() < 3 {
            let line = if edge.evidence.path == caller.span.path && edge.evidence.start_line > 0 {
                edge.evidence.start_line
            } else {
                caller.span.start_line
            };
            let inf = if edge.confidence == Confidence::Inferred {
                " [?inferred]"
            } else {
                ""
            };
            samples.push((
                format!("<- impact {}:{line} {}{inf}", caller.span.path, caller.name),
                caller.span.path,
            ));
        }
    }
    Ok((seen_callers.len(), samples))
}
