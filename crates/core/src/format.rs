use crate::{
    budget,
    delta::DeltaReport,
    flow::FlowSlice,
    handoff::{FileLock, HandoffTask},
    memory::{Conventions, MemoryEntry, MemoryHit},
    query::{ContextPack, Hit, ShortestPath},
};
use atlas_contract::{Confidence, Graph};
use std::collections::BTreeMap;

fn conf_tag(c: Confidence) -> &'static str {
    match c {
        Confidence::Explicit => "explicit",
        Confidence::Resolved => "resolved",
        Confidence::Inferred => "?inferred",
    }
}

pub(crate) fn render_memory_block(memories: &[MemoryHit], max_tokens: usize) -> String {
    if memories.is_empty() {
        return String::new();
    }
    let mut out = String::from("[memory]\n");
    let compact_summary = max_tokens > 0 && max_tokens <= 600;
    for m in memories {
        let freshness = if m.stale_anchors.is_empty() {
            "fresh".to_string()
        } else {
            format!("!verify:{}", m.stale_anchors.join(","))
        };
        let summary = if compact_summary && m.entry.summary.chars().count() > 160 {
            let clipped: String = m.entry.summary.chars().take(157).collect();
            format!("{}...", clipped.trim_end())
        } else {
            m.entry.summary.clone()
        };
        out.push_str(&format!(
            "!{} [{}|{}] {}: {}\n",
            m.entry.id, m.entry.kind, freshness, m.entry.title, summary
        ));
    }
    out
}

/// Renders a `ContextPack` in Atlas Compact Format (ACF), minimizing token usage via
/// dictionary file aliases (`F1`, `F2`) and compact 1-line signatures.
pub fn render_context_acf(pack: &ContextPack) -> String {
    if let Some(target) = &pack.compact_target {
        let span = &target.span;
        let start = span.start_line;
        let end = span.end_line.max(start);
        let stale = if pack.stale { " !stale" } else { "" };
        return if target.path_in_query {
            format!("Requested file, lines {start}-{end}{stale}\n")
        } else {
            format!("{}:{start}-{end}{stale}\n", span.path)
        };
    }
    if pack.budget_exhausted {
        return [
            "[budget] No room for context coordinates.\n",
            "[budget]\n",
            "",
        ]
        .into_iter()
        .find(|text| budget::count_tokens(text) <= pack.max_tokens)
        .unwrap_or_default()
        .into();
    }
    let mut out = String::with_capacity(1024);
    if pack.repeat_unchanged {
        out.push_str(&format!(
            "@atlas project={} rev={} level={} stale=0 repeat=1\n",
            pack.project, pack.revision, pack.level
        ));
        if pack.level == "L0" {
            out.push_str("[unchanged] Same project map & revision.\n");
        } else if pack.repeat_spans.is_empty() {
            out.push_str("[unchanged] Same query & revision; no matching targets.\n");
        } else {
            out.push_str(&format!(
                "[unchanged] Same query & revision; spans: {}\n",
                pack.repeat_spans.join(", ")
            ));
        }
        return out;
    }

    out.push_str(&format!(
        "@atlas project={} rev={} level={} stale={}\n",
        pack.project,
        pack.revision,
        pack.level,
        u8::from(pack.stale)
    ));

    if !pack.conventions.is_empty() {
        out.push_str("[conventions]\n");
        for rule in pack.conventions.iter().take(6) {
            out.push_str(&format!("- {rule}\n"));
        }
    }

    if let Some(delta) = &pack.auto_delta {
        if !delta.up_to_date {
            out.push_str(&render_delta_inline(delta));
        }
    }

    if !pack.memories.is_empty() {
        out.push_str(&render_memory_block(&pack.memories, pack.max_tokens));
    }

    if pack.level == "L0" {
        let langs: Vec<String> = pack
            .languages
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect();
        if !langs.is_empty() {
            out.push_str(&format!("[stack] {}\n", langs.join(", ")));
        }
        if !pack.subsystems.is_empty() {
            out.push_str("[subsystems]\n");
            for sub in pack.subsystems.iter().take(10) {
                out.push_str(&format!("- {sub}\n"));
            }
        } else if !pack.modules.is_empty() {
            out.push_str(&format!(
                "[modules] {}\n",
                pack.modules
                    .iter()
                    .take(30)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !pack.hubs.is_empty() {
            out.push_str("[hubs]\n");
            for hub in pack.hubs.iter().take(6) {
                out.push_str(&format!("- {hub}\n"));
            }
        }
        if !pack.entry_points.is_empty() {
            out.push_str("[entry_points]\n");
            for ep in pack.entry_points.iter().take(15) {
                out.push_str(&format!("- {ep}\n"));
            }
        }
        return out;
    }

    if pack.items.is_empty() {
        out.push_str("[targets] none matched\n");
        if !pack.omit_next && pack.missing_evidence.is_some() {
            out.push_str("[next] Use atlas_search with a specific missing target.\n");
        }
        return out;
    }

    // Build compact file alias table (F1, F2, ...) across focus items AND chain files
    let mut file_aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut file_order: Vec<(String, String)> = Vec::new();
    for item in &pack.items {
        let p = item.node.span.path.clone();
        if !file_aliases.contains_key(&p) {
            let alias = format!("F{}", file_aliases.len() + 1);
            file_aliases.insert(p.clone(), alias);
            file_order.push((p, item.node.language.clone()));
        }
    }
    for (p, lang) in &pack.chain_files {
        if !file_aliases.contains_key(p) {
            let alias = format!("F{}", file_aliases.len() + 1);
            file_aliases.insert(p.clone(), alias);
            file_order.push((p.clone(), lang.clone()));
        }
    }
    for span in &pack.read_spans {
        if !file_aliases.contains_key(&span.path) {
            let alias = format!("F{}", file_aliases.len() + 1);
            file_aliases.insert(span.path.clone(), alias);
            file_order.push((span.path.clone(), String::new()));
        }
    }

    out.push_str("[files]\n");
    for (path, lang) in &file_order {
        let alias = &file_aliases[path];
        let stale_tag = if pack.stale_files.contains(path) {
            " !stale"
        } else {
            ""
        };
        if pack.compact_coords_only || lang.is_empty() {
            out.push_str(&format!("{alias} {path}{stale_tag}\n"));
        } else {
            out.push_str(&format!("{alias} {path} ({lang}{stale_tag})\n"));
        }
    }

    if !pack.chain.is_empty() {
        out.push_str("[chain]\n");
        for raw_line in &pack.chain {
            let mut rendered = raw_line.clone();
            for (path, alias) in &file_aliases {
                let needle = format!("{path}:");
                if rendered.contains(&needle) {
                    rendered = rendered.replace(&needle, &format!("{alias}:"));
                }
            }
            out.push_str(&rendered);
            out.push('\n');
        }
    }

    if !pack.proofs.is_empty() {
        out.push_str("[proof]\n");
        for raw_proof in &pack.proofs {
            let mut rendered = raw_proof.clone();
            for (path, alias) in &file_aliases {
                let needle = format!("{path}:");
                if rendered.contains(&needle) {
                    rendered = rendered.replace(&needle, &format!("{alias}:"));
                }
            }
            out.push_str(&rendered);
            out.push('\n');
        }
    }

    if !pack.read_spans.is_empty() {
        out.push_str("[read]");
        for span in &pack.read_spans {
            out.push_str(&format!(
                " {}:{}-{}",
                file_aliases[&span.path], span.start_line, span.end_line
            ));
        }
        out.push('\n');
    }

    if let Some(raw_excerpt) = &pack.primary_excerpt {
        out.push_str("[excerpt]\n");
        let mut lines = raw_excerpt.lines();
        if let Some(header) = lines.next() {
            let mut rendered_head = header.to_string();
            for (path, alias) in &file_aliases {
                let needle = format!("{path}:");
                if rendered_head.starts_with(&needle) {
                    rendered_head = rendered_head.replacen(&needle, &format!("{alias}:"), 1);
                    break;
                }
            }
            out.push_str(&rendered_head);
            out.push('\n');
            for body_line in lines {
                out.push_str(body_line);
                out.push('\n');
            }
        }
    }

    out.push_str("[focus]\n");
    for (idx, item) in pack.items.iter().enumerate() {
        let sym_alias = format!("S{}", idx + 1);
        let f_alias = file_aliases
            .get(item.node.span.path.as_str())
            .map_or(item.node.span.path.as_str(), String::as_str);

        if item.seen_unchanged {
            out.push_str(&format!(
                "{sym_alias} ={f_alias}:{}-{} {} [seen]\n",
                item.node.span.start_line, item.node.span.end_line, item.node.name
            ));
            continue;
        }

        if pack.compact_coords_only {
            out.push_str(&format!(
                "{sym_alias} {f_alias}:{}-{} {}\n",
                item.node.span.start_line, item.node.span.end_line, item.node.name
            ));
            for rel in &item.relations {
                out.push_str(&format!("  {rel}\n"));
            }
            continue;
        }

        let sig = item
            .node
            .metadata
            .get("signature")
            .map_or(item.node.name.as_str(), String::as_str);
        let kind_prefix =
            if sig.contains(&item.node.kind) || sig.contains("fn ") || sig.contains("def ") {
                String::new()
            } else {
                format!("{} ", item.node.kind)
            };
        let upd = if item.updated_since_seen {
            " updated"
        } else {
            ""
        };
        let hub_tag = item
            .hub_callers
            .map_or_else(String::new, |n| format!(" hub:{n}"));
        out.push_str(&format!(
            "{sym_alias} {f_alias}:{}-{} {kind_prefix}{sig} [{:.2} {}{hub_tag}{upd}]\n",
            item.node.span.start_line, item.node.span.end_line, item.score, item.match_source
        ));
        if !pack.omit_docs {
            if let Some(doc) = item.node.metadata.get("doc").filter(|d| !d.is_empty()) {
                out.push_str(&format!("  # {doc}\n"));
            }
        }
        for rel in &item.relations {
            let mut r_line = rel.clone();
            for (path, alias) in &file_aliases {
                let needle = format!("{path}:");
                if r_line.contains(&needle) {
                    r_line = r_line.replace(&needle, &format!("{alias}:"));
                }
            }
            out.push_str(&format!("  {r_line}\n"));
        }
        if let Some(code) = &item.code_slice {
            out.push_str("  ```code\n");
            for line in code.lines() {
                out.push_str("  ");
                out.push_str(line);
                out.push('\n');
            }
            out.push_str("  ```\n");
        }
    }

    if !pack.omit_next {
        if pack.small_repo_complete {
            out.push_str("[complete] Small repo map complete; read target file lines directly.\n");
        } else if pack.level == "L2" {
            let stale_note = if pack.stale {
                " (index stale: call atlas_refresh if newly merged/edited files are missing)"
            } else {
                ""
            };
            let next = match pack.missing_evidence.as_deref() {
                Some("target") if !pack.read_spans.is_empty() => format!("[next] Weak match. Check [read] first.{stale_note}\n"),
                Some("target") => format!("[next] Weak target evidence. Use atlas_search for the specific missing target.{stale_note}\n"),
                Some("write") => format!("[next] Write unconfirmed. Read [read]; for a missing link use atlas_inspect (flow, small limit).{stale_note}\n"),
                Some("relation") => format!("[next] Relation unconfirmed. Read [read]; use atlas_inspect for the specific missing link.{stale_note}\n"),
                _ if pack.primary_excerpt.is_some() && pack.read_spans.len() <= 1 => format!("[next] Primary [read] lines are shown in [excerpt]; answer or edit directly when they cover the task.{stale_note}\n"),
                _ if pack.primary_excerpt.is_some() => format!("[next] First [read] window is shown in [excerpt] (do not re-read it); read remaining [read] spans only if needed.{stale_note}\n"),
                _ if !pack.read_spans.is_empty() => format!("[next] Read [read] and short ranges around any required (at ...) sites. Answer when those lines cover the task.{stale_note}\n"),
                _ if pack.stale => format!("[next] Index stale after recent file/branch changes: call atlas_refresh if newly merged files are missing.\n"),
                _ => String::new(),
            };
            out.push_str(&next);
        }
    }
    out
}

pub fn render_search_acf(revision: u64, hits: &[Hit]) -> String {
    let mut out = format!("@atlas rev={revision} hits={}\n", hits.len());
    for (idx, hit) in hits.iter().enumerate() {
        let sig = hit
            .node
            .metadata
            .get("signature")
            .map_or(hit.node.name.as_str(), String::as_str);
        out.push_str(&format!(
            "{}. {}:{} ({}-{}) [{}] {} — {}\n",
            idx + 1,
            hit.evidence.path,
            hit.evidence.start_line,
            hit.node.span.start_line,
            hit.node.span.end_line,
            hit.node.kind,
            sig,
            hit.reason
        ));
    }
    out
}

pub fn render_graph_acf(revision: u64, mode: &str, target: &str, graph: &Graph) -> String {
    let mut out = format!(
        "@atlas rev={revision} mode={mode} target={target} nodes={} edges={} truncated={}\n",
        graph.nodes.len(),
        graph.edges.len(),
        u8::from(graph.truncated)
    );
    let mut aliases: BTreeMap<&str, String> = BTreeMap::new();
    out.push_str("[nodes]\n");
    for (idx, node) in graph.nodes.iter().enumerate() {
        let alias = format!("N{}", idx + 1);
        aliases.insert(node.id.as_str(), alias.clone());
        let sig = node
            .metadata
            .get("signature")
            .map_or(node.name.as_str(), String::as_str);
        out.push_str(&format!(
            "{alias} {}:{}-{} [{}] {sig}\n",
            node.span.path, node.span.start_line, node.span.end_line, node.kind
        ));
    }
    if !graph.edges.is_empty() {
        out.push_str("[edges]\n");
        let mut grouped: BTreeMap<(String, String, String, &'static str, String), Vec<u32>> =
            BTreeMap::new();
        for edge in graph.edges.iter().take(120) {
            let src = aliases
                .get(edge.source.as_str())
                .map_or(edge.source.as_str(), String::as_str)
                .to_string();
            let dst = aliases
                .get(edge.target.as_str())
                .map_or(edge.target.as_str(), String::as_str)
                .to_string();
            grouped
                .entry((
                    src,
                    dst,
                    edge.kind.clone(),
                    conf_tag(edge.confidence),
                    edge.evidence.path.clone(),
                ))
                .or_default()
                .push(edge.evidence.start_line);
        }
        for ((src, dst, kind, conf, path), mut lines) in grouped.into_iter().take(50) {
            lines.sort_unstable();
            lines.dedup();
            let line_str = lines
                .iter()
                .take(6)
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            out.push_str(&format!(
                "{src} -> {dst} ({kind}, {conf}, {path}:{line_str})\n"
            ));
        }
    }
    let meaningful: Vec<_> = graph
        .unresolved
        .iter()
        .filter(|r| crate::flow::is_meaningful_unresolved(r))
        .take(10)
        .collect();
    if !meaningful.is_empty() {
        out.push_str("[!unresolved]\n");
        for r in meaningful {
            out.push_str(&format!(
                "- {} ({}) at {}:{}\n",
                r.query, r.kind, r.evidence.path, r.evidence.start_line
            ));
        }
    }
    out
}

pub fn render_flow_acf(revision: u64, slice: &FlowSlice) -> String {
    let sig = slice
        .root
        .metadata
        .get("signature")
        .map_or(slice.root.name.as_str(), String::as_str);
    let mut out = format!(
        "@atlas rev={revision} mode=flow root={}:{}-{} [{}] {sig}\n",
        slice.root.span.path, slice.root.span.start_line, slice.root.span.end_line, slice.root.kind
    );
    if !slice.incoming_callers.is_empty() {
        out.push_str("[triggers]\n");
        for step in &slice.incoming_callers {
            out.push_str(&format!(
                "<- {} ({}:{}, {}, {})\n",
                step.to_node.name,
                step.to_node.span.path,
                step.evidence_line,
                step.edge_kind,
                conf_tag(step.confidence)
            ));
        }
    }
    if !slice.forward_steps.is_empty() {
        out.push_str("[execution_chain]\n");
        for step in &slice.forward_steps {
            let indent = "  ".repeat(step.depth.saturating_sub(1));
            out.push_str(&format!(
                "{indent}{} -> {} ({}:{}-{}, {}, {})\n",
                step.from_label,
                step.to_node.name,
                step.to_node.span.path,
                step.to_node.span.start_line,
                step.to_node.span.end_line,
                step.edge_kind,
                conf_tag(step.confidence)
            ));
        }
    }
    if !slice.dynamic_boundaries.is_empty() {
        out.push_str("[!dynamic_or_external]\n");
        for d in &slice.dynamic_boundaries {
            out.push_str(&format!(
                "- {} ({}) at {}:{}\n",
                d.query, d.kind, d.evidence.path, d.evidence.start_line
            ));
        }
    }
    if !slice.related_tests.is_empty() {
        out.push_str("[tests]\n");
        for t in &slice.related_tests {
            out.push_str(&format!(
                "~ {}:{} {}\n",
                t.span.path, t.span.start_line, t.name
            ));
        }
    }
    if !slice.env_vars.is_empty() {
        out.push_str(&format!("[env] {}\n", slice.env_vars.join(", ")));
    }
    out
}

fn render_delta_inline(delta: &DeltaReport) -> String {
    let mut out = format!(
        "[delta rev {}->{}]\n",
        delta.from_revision, delta.to_revision
    );
    if !delta.files_added.is_empty() {
        out.push_str(&format!("  +files: {}\n", delta.files_added.join(", ")));
    }
    if !delta.files_modified.is_empty() {
        out.push_str(&format!("  ~files: {}\n", delta.files_modified.join(", ")));
    }
    if !delta.files_removed.is_empty() {
        out.push_str(&format!("  -files: {}\n", delta.files_removed.join(", ")));
    }
    if !delta.signatures_changed.is_empty() {
        out.push_str(&format!(
            "  !sig_changed: {}\n",
            delta.signatures_changed.join(", ")
        ));
    }
    if !delta.symbols_added.is_empty() {
        out.push_str(&format!("  +symbols: {}\n", delta.symbols_added.join(", ")));
    }
    if !delta.bodies_changed.is_empty() {
        out.push_str(&format!("  ~bodies: {}\n", delta.bodies_changed.join(", ")));
    }
    if !delta.symbols_removed.is_empty() {
        out.push_str(&format!(
            "  -symbols: {}\n",
            delta.symbols_removed.join(", ")
        ));
    }
    if !delta.architecture_added.is_empty() {
        out.push_str(&format!(
            "  +arch: {}\n",
            delta.architecture_added.join("; ")
        ));
    }
    if !delta.architecture_removed.is_empty() {
        out.push_str(&format!(
            "  -arch: {}\n",
            delta.architecture_removed.join("; ")
        ));
    }
    if !delta.affected_tests.is_empty() {
        out.push_str(&format!(
            "  ~affected_tests: {}\n",
            delta.affected_tests.join(", ")
        ));
    }
    out
}

pub fn render_delta_acf(delta: &DeltaReport) -> String {
    if delta.up_to_date {
        return format!(
            "@atlas delta rev={} status=up_to_date verified_session={}\n",
            delta.to_revision,
            u8::from(delta.session_verified)
        );
    }
    let mut out = format!(
        "@atlas delta from_rev={} to_rev={} verified_session={}\n",
        delta.from_revision,
        delta.to_revision,
        u8::from(delta.session_verified)
    );
    if !delta.session_verified {
        out.push_str("[note] Session had no prior watermark; showing latest revision diff. Call atlas_context for full baseline.\n");
    }
    out.push_str(&render_delta_inline(delta));
    out
}

pub fn render_memory_acf(
    hits: &[MemoryHit],
    entries: &[MemoryEntry],
    conv: Option<&Conventions>,
) -> String {
    let mut out = String::from("@atlas memory\n");
    if let Some(c) = conv.filter(|c| !c.rules.is_empty()) {
        out.push_str("[conventions]\n");
        for r in &c.rules {
            out.push_str(&format!("- {r}\n"));
        }
    }
    if !hits.is_empty() {
        out.push_str("[matches]\n");
        for h in hits {
            let state = if h.stale_anchors.is_empty() {
                "fresh".to_string()
            } else {
                format!("!stale:{}", h.stale_anchors.join(","))
            };
            out.push_str(&format!(
                "- {} [{}|{}|{:.2}] {}: {}\n",
                h.entry.id, h.entry.kind, state, h.score, h.entry.title, h.entry.summary
            ));
        }
    } else if !entries.is_empty() {
        out.push_str("[entries]\n");
        for e in entries.iter().take(25) {
            out.push_str(&format!(
                "- {} [{}|rev={}] {}: {}\n",
                e.id, e.kind, e.revision, e.title, e.summary
            ));
        }
    } else {
        out.push_str("(empty)\n");
    }
    out
}

pub fn render_handoff_acf(
    task: &HandoffTask,
    delta: Option<&DeltaReport>,
    conflicts: &[FileLock],
) -> String {
    let mut out = format!(
        "@atlas handoff id={} status={} role={} base_rev={} tokens~{}\n",
        task.id,
        task.status,
        task.role,
        task.base_revision,
        budget::count_tokens(&task.compiled_context)
    );
    out.push_str(&format!("title: {}\ngoal: {}\n", task.title, task.goal));
    if !task.scope_paths.is_empty() {
        out.push_str(&format!("scope: {}\n", task.scope_paths.join(", ")));
    }
    if !task.constraints.is_empty() {
        out.push_str("[constraints]\n");
        for c in &task.constraints {
            out.push_str(&format!("- {c}\n"));
        }
    }
    if !conflicts.is_empty() {
        out.push_str("[!lock_warning]\n");
        for l in conflicts {
            out.push_str(&format!(
                "- {} is currently locked by {} ({})\n",
                l.path_pattern, l.owner_agent, l.task_id
            ));
        }
    }
    if !task.boundary_contracts.is_empty() {
        out.push_str("[contracts]\n");
        for c in &task.boundary_contracts {
            out.push_str(&format!("- {c}\n"));
        }
    }
    if !task.verification_tests.is_empty() {
        out.push_str(&format!(
            "[verify_tests] {}\n",
            task.verification_tests.join(", ")
        ));
    }
    if let Some(d) = delta.filter(|d| !d.up_to_date) {
        out.push_str(&render_delta_inline(d));
    }
    out.push_str("--- context ---\n");
    out.push_str(&task.compiled_context);
    out
}

pub fn render_path_acf(
    revision: u64,
    from: &str,
    to: &str,
    path_opt: Option<&ShortestPath>,
) -> String {
    let Some(path) = path_opt else {
        return format!(
            "@atlas rev={revision} mode=path from={from} to={to} found=0\n[path] No structural path found within hop limit.\n"
        );
    };
    let mut out = format!(
        "@atlas rev={revision} mode=path from={} to={} hops={} cost={}\n",
        path.from.name,
        path.to.name,
        path.hops.len(),
        path.total_cost
    );
    if path.hops.is_empty() {
        out.push_str(&format!(
            "[same] {}:{}-{} {}\n",
            path.from.span.path, path.from.span.start_line, path.from.span.end_line, path.from.name
        ));
        return out;
    }
    out.push_str("[path]\n");
    for (idx, hop) in path.hops.iter().enumerate() {
        out.push_str(&format!(
            "{}. {}:{} {} {} [{}|{}] {}:{} {} (at {}:{})\n",
            idx + 1,
            hop.from.span.path,
            hop.from.span.start_line,
            hop.from.name,
            hop.direction,
            hop.edge_kind,
            conf_tag(hop.confidence),
            hop.to.span.path,
            hop.to.span.start_line,
            hop.to.name,
            hop.evidence_path,
            hop.evidence_line
        ));
    }
    out
}
