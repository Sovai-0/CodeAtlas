use anyhow::{Context, Result};
use atlas_contract::Node;
use ndarray::Array2;
use ort::{environment::Environment, session::Session, value::TensorRef};
use rayon::prelude::*;
use rusqlite::{params, Connection, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use tokenizers::{PaddingParams, PaddingStrategy, Tokenizer, TruncationParams};

const MODEL_FOLDER: &str = "multilingual-e5-small-int8";
const EMBED_DIMS: usize = 384;
const MAX_SEQ_LEN: usize = 96;
const BATCH_SIZE: usize = 64;

struct MultilingualEngine {
    _env: Environment,
    session: Session,
    tokenizer: Tokenizer,
    needs_token_type_ids: bool,
    pad_id: u32,
}

static ENGINE: LazyLock<Option<Mutex<MultilingualEngine>>> = LazyLock::new(|| {
    let dir = discover_model_dir()?;
    match MultilingualEngine::load(&dir) {
        Ok(engine) => Some(Mutex::new(engine)),
        Err(_) => None,
    }
});

pub fn is_semantic_available() -> bool {
    ENGINE.is_some()
}

pub fn discover_model_dir() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("CODEATLAS_MODEL_DIR") {
        let path = PathBuf::from(custom);
        if is_valid_model_dir(&path) {
            return Some(path);
        }
    }
    if let Ok(raw_exe) = std::env::current_exe() {
        let exe = raw_exe.canonicalize().unwrap_or(raw_exe);
        if let Some(exe_dir) = exe.parent() {
            for candidate in [
                exe_dir.join("models").join(MODEL_FOLDER),
                exe_dir.join("resources").join("models").join(MODEL_FOLDER),
                exe_dir
                    .join("..")
                    .join("Resources")
                    .join("models")
                    .join(MODEL_FOLDER),
                exe_dir.join("../lib/CodeAtlas/models").join(MODEL_FOLDER),
                exe_dir
                    .join("../lib/codeatlas-desktop/models")
                    .join(MODEL_FOLDER),
                PathBuf::from("/usr/lib/CodeAtlas/models").join(MODEL_FOLDER),
                PathBuf::from("/usr/lib/codeatlas-desktop/models").join(MODEL_FOLDER),
                // Dev / cargo test layout (`target/debug/deps/...` -> workspace root)
                exe_dir.join("../../models").join(MODEL_FOLDER),
                exe_dir.join("../../../models").join(MODEL_FOLDER),
            ] {
                if is_valid_model_dir(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    #[cfg(debug_assertions)]
    {
        let manifest_candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../models")
            .join(MODEL_FOLDER);
        if is_valid_model_dir(&manifest_candidate) {
            return Some(manifest_candidate);
        }
    }
    None
}

fn is_valid_model_dir(dir: &Path) -> bool {
    dir.join("model_quantized.onnx").is_file() && dir.join("tokenizer.json").is_file()
}

impl MultilingualEngine {
    fn load(dir: &Path) -> Result<Self> {
        let env = ort::init()
            .with_name("codeatlas")
            .with_telemetry(false)
            .build()
            .map_err(|e| anyhow::anyhow!("ORT init failed: {e}"))?;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8));
        let onnx_path = dir.join("model_quantized.onnx");
        let session = Session::builder(&env)
            .map_err(|e| anyhow::anyhow!("ORT session builder failed: {e}"))?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("ORT thread config failed: {e}"))?
            .commit_from_file(&onnx_path)
            .with_context(|| format!("Failed to load {}", onnx_path.display()))?;

        let needs_token_type_ids = session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");

        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| anyhow::anyhow!("Failed to load tokenizer.json: {e}"))?;
        let pad_id = tokenizer
            .token_to_id("<pad>")
            .or_else(|| tokenizer.token_to_id("[PAD]"))
            .unwrap_or(0);
        let pad_token = if tokenizer.token_to_id("<pad>") == Some(pad_id) {
            "<pad>"
        } else {
            "[PAD]"
        };
        let _ = tokenizer.with_truncation(Some(TruncationParams {
            max_length: MAX_SEQ_LEN,
            ..Default::default()
        }));
        tokenizer.with_padding(Some(PaddingParams {
            strategy: PaddingStrategy::BatchLongest,
            pad_id,
            pad_token: pad_token.into(),
            ..Default::default()
        }));

        Ok(Self {
            _env: env,
            session,
            tokenizer,
            needs_token_type_ids,
            pad_id,
        })
    }

    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<i8>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let encodings = self
            .tokenizer
            .encode_batch(texts.to_vec(), true)
            .map_err(|e| anyhow::anyhow!("Tokenization failed: {e}"))?;
        let batch = encodings.len();
        let seq_len = encodings
            .iter()
            .map(|enc| enc.get_ids().len())
            .max()
            .unwrap_or(1)
            .max(1);

        let mut ids_flat = Vec::with_capacity(batch * seq_len);
        let mut mask_flat = Vec::with_capacity(batch * seq_len);
        for enc in &encodings {
            let ids = enc.get_ids();
            let mask = enc.get_attention_mask();
            for i in 0..seq_len {
                ids_flat.push(i64::from(*ids.get(i).unwrap_or(&self.pad_id)));
                mask_flat.push(i64::from(*mask.get(i).unwrap_or(&0)));
            }
        }

        let input_ids = Array2::from_shape_vec((batch, seq_len), ids_flat)?;
        let attention_mask = Array2::from_shape_vec((batch, seq_len), mask_flat.clone())?;
        let token_types = Array2::<i64>::zeros((batch, seq_len));

        let outputs = if self.needs_token_type_ids {
            self.session
                .run(ort::inputs![
                    "input_ids" => TensorRef::from_array_view(&input_ids)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                    "attention_mask" => TensorRef::from_array_view(&attention_mask)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                    "token_type_ids" => TensorRef::from_array_view(&token_types)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                ])
                .map_err(|e| anyhow::anyhow!("ORT run failed: {e}"))?
        } else {
            self.session
                .run(ort::inputs![
                    "input_ids" => TensorRef::from_array_view(&input_ids)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                    "attention_mask" => TensorRef::from_array_view(&attention_mask)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                ])
                .map_err(|e| anyhow::anyhow!("ORT run failed: {e}"))?
        };

        let tensor = outputs[0]
            .try_extract_array::<f32>()
            .map_err(|e| anyhow::anyhow!("ORT extract failed: {e}"))?;
        let shape = tensor.shape();
        let data = tensor
            .as_slice()
            .context("Expected contiguous output tensor")?;

        let mut results = Vec::with_capacity(batch);
        if shape.len() == 3 {
            let dim = shape[2];
            for b in 0..batch {
                let mut pooled = vec![0.0f32; dim];
                let mut count = 0.0f32;
                for s in 0..seq_len {
                    let m = mask_flat[b * seq_len + s] as f32;
                    if m > 0.0 {
                        let offset = (b * seq_len + s) * dim;
                        for d in 0..dim {
                            pooled[d] += data[offset + d] * m;
                        }
                        count += m;
                    }
                }
                let denom = count.max(1e-9);
                for v in &mut pooled {
                    *v /= denom;
                }
                results.push(quantize_l2(&pooled));
            }
        } else if shape.len() == 2 {
            let dim = shape[1];
            for b in 0..batch {
                let offset = b * dim;
                results.push(quantize_l2(&data[offset..offset + dim]));
            }
        } else {
            anyhow::bail!("Unexpected embedding output shape: {shape:?}");
        }
        Ok(results)
    }
}

fn quantize_l2(vec: &[f32]) -> Vec<i8> {
    let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
    vec.iter()
        .map(|v| ((v / norm) * 127.0).round().clamp(-127.0, 127.0) as i8)
        .collect()
}

pub fn embed_query(query: &str) -> Option<Vec<i8>> {
    let mutex = ENGINE.as_ref()?;
    let mut engine = mutex.lock().ok()?;
    let formatted = format!("query: {}", query.trim());
    engine.embed_batch(&[formatted]).ok()?.into_iter().next()
}

pub fn embed_passages(passages: &[String]) -> Option<Vec<Vec<i8>>> {
    if passages.is_empty() {
        return Some(Vec::new());
    }
    let mutex = ENGINE.as_ref()?;
    let mut engine = mutex.lock().ok()?;
    let mut all = Vec::with_capacity(passages.len());
    for chunk in passages.chunks(BATCH_SIZE) {
        let prefixed: Vec<String> = chunk.iter().map(|p| format!("passage: {p}")).collect();
        let batch = engine.embed_batch(&prefixed).ok()?;
        all.extend(batch);
    }
    Some(all)
}

#[inline]
pub fn cosine_i8(left: &[i8], right: &[i8]) -> f64 {
    if left.len() != right.len() || left.is_empty() {
        return 0.0;
    }
    let dot: i32 = left
        .iter()
        .zip(right.iter())
        .map(|(&a, &b)| i32::from(a) * i32::from(b))
        .sum();
    f64::from(dot) / (127.0 * 127.0)
}

pub fn split_identifiers(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut prev_lower = false;
    for ch in text.chars() {
        if matches!(ch, '_' | '-' | '/' | '.' | ':') {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower {
            out.push(' ');
        }
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
        prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Builds a rich, compact AST Symbol Card for semantic embedding (~40-100 tokens).
pub fn build_symbol_card(node: &Node, callees: &[&str]) -> (String, String) {
    let qname = node
        .metadata
        .get("qualified_name")
        .map_or(node.name.as_str(), String::as_str);
    let sig = node.metadata.get("signature").map_or(qname, String::as_str);
    let doc = node.metadata.get("doc").map_or("", String::as_str);
    let words = split_identifiers(&format!("{} {}", node.span.path, qname));
    let calls = if callees.is_empty() {
        String::new()
    } else {
        format!(
            " | calls: {}",
            callees
                .iter()
                .take(8)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let doc_part = if doc.is_empty() {
        String::new()
    } else {
        format!(" | doc: {doc}")
    };
    let card = format!(
        "{} ({}) {} {sig} | terms: {words}{doc_part}{calls}",
        node.span.path, node.language, node.kind
    );
    let hash = blake3::hash(card.as_bytes()).to_hex()[..16].to_string();
    (card, hash)
}

/// Incrementally updates `symbol_vectors` in SQLite, only embedding symbols whose `card_hash` changed.
pub fn sync_symbol_vectors(
    txn: &Transaction<'_>,
    nodes: &BTreeMap<String, Node>,
    callees_by_source: &BTreeMap<String, Vec<String>>,
    cancelled: &std::sync::atomic::AtomicBool,
    on_progress: impl FnMut(usize, usize),
) -> Result<usize> {
    sync_symbol_vectors_with_mode(txn, nodes, callees_by_source, false, cancelled, on_progress)
}

pub(crate) fn sync_symbol_vectors_with_mode(
    txn: &Transaction<'_>,
    nodes: &BTreeMap<String, Node>,
    callees_by_source: &BTreeMap<String, Vec<String>>,
    stable: bool,
    cancelled: &std::sync::atomic::AtomicBool,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<usize> {
    if !is_semantic_available() {
        return Ok(0);
    }
    let mut existing: BTreeMap<String, String> = BTreeMap::new();
    {
        let mut stmt = txn.prepare("SELECT node_id, card_hash FROM symbol_vectors")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        for row in rows {
            let (id, hash) = row?;
            existing.insert(id, hash);
        }
    }

    let mut active_ids = BTreeSet::new();
    let mut pending: Vec<(String, String, String, String)> = Vec::new();
    for node in nodes.values() {
        if matches!(
            node.kind.as_str(),
            "file" | "module" | "external_dependency" | "config_key" | "selector" | "test"
        ) {
            continue;
        }
        active_ids.insert(node.id.as_str());
        let callees: Vec<&str> = callees_by_source
            .get(&node.id)
            .map(|list| list.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let (card, mut hash) = build_symbol_card(node, &callees);
        if stable {
            hash.insert_str(0, "single:");
        }
        if existing.get(&node.id).is_some_and(|old| old == &hash) {
            continue;
        }
        pending.push((node.id.clone(), node.span.path.clone(), hash, card));
    }

    // Prune deleted symbol vectors
    {
        let mut del = txn.prepare("DELETE FROM symbol_vectors WHERE node_id = ?1")?;
        for old_id in existing.keys() {
            if !active_ids.contains(old_id.as_str()) {
                del.execute([old_id])?;
            }
        }
    }

    if pending.is_empty() {
        return Ok(0);
    }

    let total_pending = pending.len();
    on_progress(0, total_pending);
    let mut embedded = 0usize;
    let mut ins = txn.prepare(
        "INSERT OR REPLACE INTO symbol_vectors(node_id, path, card_hash, dims, vector) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    // Dynamic INT8 inference can depend on other passages in the batch.
    // Keep memory embeddings and the default indexing path unchanged.
    for chunk in pending.chunks(if stable { 1 } else { BATCH_SIZE }) {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            anyhow::bail!("Indexing cancelled");
        }
        let texts: Vec<String> = chunk.iter().map(|(_, _, _, card)| card.clone()).collect();
        let Some(vectors) = embed_passages(&texts) else {
            break;
        };
        for ((id, path, hash, _), vec_i8) in chunk.iter().zip(vectors.into_iter()) {
            let bytes: Vec<u8> = vec_i8.into_iter().map(|b| b as u8).collect();
            ins.execute(params![id, path, hash, EMBED_DIMS as i64, bytes])?;
            embedded += 1;
        }
        on_progress(embedded, total_pending);
    }
    Ok(embedded)
}

/// Searches `symbol_vectors` for top-K semantically matching symbols.
pub fn search_symbol_vectors(
    db: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<(String, f64)>> {
    let Some(q_vec) = embed_query(query) else {
        return Ok(Vec::new());
    };
    let mut stmt = db.prepare_cached("SELECT node_id, vector FROM symbol_vectors")?;
    let rows: Vec<(String, Vec<u8>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;

    let mut scored: Vec<(String, f64)> = if rows.len() > 2_000 {
        rows.into_par_iter()
            .filter_map(|(id, blob)| {
                let d_vec: &[i8] =
                    unsafe { std::slice::from_raw_parts(blob.as_ptr() as *const i8, blob.len()) };
                let sim = cosine_i8(&q_vec, d_vec);
                (sim > 0.25).then_some((id, sim))
            })
            .collect()
    } else {
        rows.into_iter()
            .filter_map(|(id, blob)| {
                let d_vec: &[i8] =
                    unsafe { std::slice::from_raw_parts(blob.as_ptr() as *const i8, blob.len()) };
                let sim = cosine_i8(&q_vec, d_vec);
                (sim > 0.25).then_some((id, sim))
            })
            .collect()
    };

    scored.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(limit);
    Ok(scored)
}
