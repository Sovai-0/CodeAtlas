use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use tiktoken_rs::{o200k_base, CoreBPE};

static BPE: LazyLock<Option<CoreBPE>> = LazyLock::new(|| o200k_base().ok());

/// Count real BPE tokens (`o200k_base`), falling back to calibrated UTF-8 estimate only if unavailable.
pub fn count_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    if let Some(bpe) = BPE.as_ref() {
        bpe.encode_ordinary(text).len()
    } else {
        text.len().div_ceil(4).max(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextLevel {
    /// L0: Project map, tech stack, entry points, conventions (~300-450 tokens)
    L0,
    /// L1: Ranked target files, symbol signatures & line ranges, memory (~400-750 tokens)
    L1,
    /// L2: L1 + immediate call/dataflow/test subgraph without raw code snippets (~600-1400 tokens)
    L2,
    /// L3: L2 + deduplicated AST source slices for top symbols (~1500-3500 tokens)
    L3,
    /// L4: Full source slices up to explicit caller token ceiling
    L4,
}

impl Default for ContextLevel {
    fn default() -> Self {
        Self::L2
    }
}

impl ContextLevel {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or("L2").trim().to_ascii_lowercase().as_str() {
            "l0" | "0" | "map" | "overview" => Self::L0,
            "l1" | "1" | "locate" | "targets" => Self::L1,
            "l2" | "2" | "default" | "graph" | "work" => Self::L2,
            "l3" | "3" | "code" | "snippets" | "slices" => Self::L3,
            "l4" | "4" | "full" => Self::L4,
            _ => Self::L2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::L0 => "L0",
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::L3 => "L3",
            Self::L4 => "L4",
        }
    }

    pub fn default_budget(self) -> usize {
        match self {
            Self::L0 => 450,
            Self::L1 => 750,
            Self::L2 => 1_200,
            Self::L3 => 2_800,
            Self::L4 => 8_000,
        }
    }

    pub fn includes_graph(self) -> bool {
        matches!(self, Self::L2 | Self::L3 | Self::L4)
    }

    pub fn includes_code(self) -> bool {
        matches!(self, Self::L3 | Self::L4)
    }
}

/// Tracks covered line intervals per file to eliminate duplicate/overlapping source snippets.
#[derive(Default)]
pub struct SpanDeduplicator {
    covered: BTreeMap<String, Vec<(u32, u32)>>,
}

impl SpanDeduplicator {
    /// Returns `true` if `[start, end]` adds meaningful uncovered lines in `path`,
    /// recording the merged interval. Returns `false` if >= 75% of `[start, end]` is already covered.
    pub fn claim(&mut self, path: &str, start: u32, end: u32) -> bool {
        let start = start.max(1);
        let end = end.max(start);
        let total = (end - start + 1) as usize;
        let intervals = self.covered.entry(path.to_string()).or_default();

        let mut overlap = 0usize;
        for &(s, e) in intervals.iter() {
            if s <= end && e >= start {
                let ov_s = s.max(start);
                let ov_e = e.min(end);
                overlap += (ov_e - ov_s + 1) as usize;
            }
        }
        if overlap * 4 >= total * 3 {
            return false;
        }
        intervals.push((start, end));
        intervals.sort_unstable_by_key(|&(s, _)| s);
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(intervals.len());
        for (s, e) in intervals.drain(..) {
            if let Some(last) = merged.last_mut() {
                if s <= last.1.saturating_add(1) {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        *intervals = merged;
        true
    }
}

/// Filters ranked items using an adaptive score drop-off cutoff so responses never pad weak noise
/// just to fill `max_tokens`.
pub fn apply_relevance_cutoff<T, FId, FPath>(
    ranked: Vec<(f64, T)>,
    min_ratio_to_best: f64,
    max_per_file: usize,
    max_items: usize,
    id_fn: FId,
    path_fn: FPath,
) -> Vec<(f64, T)>
where
    FId: Fn(&T) -> &str,
    FPath: Fn(&T) -> &str,
{
    let Some(&(best_score, _)) = ranked.first() else {
        return Vec::new();
    };
    if best_score <= 0.0 {
        return Vec::new();
    }
    let threshold = best_score * min_ratio_to_best;
    let mut seen_ids = BTreeSet::new();
    let mut per_file: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = Vec::new();

    for (idx, (score, item)) in ranked.into_iter().enumerate() {
        if idx > 0 && score < threshold {
            break;
        }
        if !seen_ids.insert(id_fn(&item).to_string()) {
            continue;
        }
        let file_count = per_file.entry(path_fn(&item).to_string()).or_insert(0);
        if *file_count >= max_per_file {
            continue;
        }
        *file_count += 1;
        out.push((score, item));
        if out.len() >= max_items {
            break;
        }
    }
    out
}
