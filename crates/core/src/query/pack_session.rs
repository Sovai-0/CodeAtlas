use super::{
    build_context, is_stale,
    search::{has_flow_markers, is_test_node},
    CompactTarget, ContextItem, ContextPack,
};
use crate::{
    budget::{self, ContextLevel},
    delta, format, index_dir, memory, Change,
};
use anyhow::Result;
use atlas_contract::Span;
use rusqlite::{Connection, OptionalExtension};
use std::{collections::BTreeSet, path::Path, time::SystemTime};

pub(crate) fn referenced_files(pack: &ContextPack) -> BTreeSet<String> {
    pack.items
        .iter()
        .flat_map(|item| std::iter::once(&item.node.span.path).chain(&item.relation_files))
        .chain(pack.chain_files.iter().map(|(path, _)| path))
        .chain(pack.read_spans.iter().map(|span| &span.path))
        .cloned()
        .collect()
}

pub(crate) fn chain_test_coordinate(pack: &ContextPack) -> Option<(&str, u32)> {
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

pub(crate) fn span_coordinate(span: &Span) -> String {
    format!("{}:{}-{}", span.path, span.start_line, span.end_line)
}

pub(crate) fn note_fingerprint(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

pub(crate) fn memory_fingerprint(hit: &memory::MemoryHit) -> String {
    // A restore can change the displayed text without changing the timestamp.
    let e = &hit.entry;
    note_fingerprint(&format!(
        "{:?}",
        (
            &e.id,
            e.updated_at,
            &hit.stale_anchors,
            &e.title,
            &e.summary
        )
    ))
}

pub(crate) fn indexed_hash(db: &Connection, path: &str) -> Result<Option<String>> {
    let mut stmt = db.prepare_cached("SELECT hash FROM files WHERE path = ?1")?;
    Ok(stmt.query_row([path], |row| row.get(0)).optional()?)
}

pub(crate) fn refresh_pack_staleness(
    root: &Path,
    db: &Connection,
    pack: &mut ContextPack,
) -> Result<()> {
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
pub(crate) fn enforce_pack_budget(pack: &mut ContextPack, query: &str) {
    let max_tokens = pack.max_tokens;
    // Cap [memory] share (~28% of max_tokens) on code context packs before overall check so
    // multiple verbose memories never crowd out [focus], [chain], or [proof] at compact budgets.
    if pack.level != "L0"
        && !pack.repeat_unchanged
        && !pack.items.is_empty()
        && !pack.memories.is_empty()
        && max_tokens > 0
    {
        let mem_cap = (max_tokens * 28 / 100).max(75);
        while pack.memories.len() > 1
            && budget::count_tokens(&format::render_memory_block(&pack.memories, max_tokens))
                > mem_cap
        {
            pack.memories.pop();
        }
        if max_tokens <= 520
            && budget::count_tokens(&format::render_memory_block(&pack.memories, max_tokens))
                > (max_tokens * 36 / 100).max(85)
        {
            pack.memories.pop();
        }
    }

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

    // 0. Drop L2 primary excerpt first when budget is tight
    if pack.primary_excerpt.take().is_some() {
        cur = measure(pack);
        if cur <= max_tokens {
            pack.used_tokens = cur;
            return;
        }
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

    // 4. Drop doc comments & micro-proofs when budget is tight
    pack.omit_docs = true;
    cur = measure(pack);
    if cur <= max_tokens {
        pack.used_tokens = cur;
        return;
    }
    while !pack.proofs.is_empty() && cur > max_tokens {
        pack.proofs.pop();
        cur = measure(pack);
    }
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

    // 6. A compact L2 chain and its test take priority over secondary results.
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
    while !pack.hubs.is_empty() && cur > max_tokens {
        pack.hubs.pop();
        cur = measure(pack);
    }
    while !pack.subsystems.is_empty() && cur > max_tokens {
        pack.subsystems.pop();
        cur = measure(pack);
    }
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

pub(crate) fn focus_fingerprint(item: &ContextItem, detail_key: &str) -> String {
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

pub(crate) enum ContextSessionMode<'a> {
    Stateless,
    Explicit(&'a str),
    Automatic(&'a mut ContextSession),
}

impl ContextSessionMode<'_> {
    pub(crate) fn previous(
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

    pub(crate) fn remember(
        &mut self,
        root: &Path,
        epoch: &str,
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
            .map(|note| note + epoch)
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
