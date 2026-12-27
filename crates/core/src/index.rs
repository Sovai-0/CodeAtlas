use crate::{
    exports, index_dir, is_reparse_point, memory, now, privacy, project_root, semantic,
    validate_index_dir,
};
use anyhow::{bail, Context, Result};
use atlas_contract::{
    file_id, module_id, Analysis, Confidence, Edge, Node, Reference, Span, SCHEMA_VERSION,
};
use fs4::fs_std::FileExt;
use ignore::{overrides::OverrideBuilder, WalkBuilder};
use rayon::prelude::*;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, UNIX_EPOCH},
};

const SCHEMA: &str = r"
    CREATE TABLE IF NOT EXISTS files(
        path TEXT PRIMARY KEY,
        hash TEXT NOT NULL,
        size INTEGER NOT NULL DEFAULT 0,
        mtime_sec INTEGER NOT NULL DEFAULT 0,
        mtime_nsec INTEGER NOT NULL DEFAULT 0,
        export_hash TEXT NOT NULL DEFAULT '',
        diagnostics_count INTEGER NOT NULL DEFAULT 0,
        language TEXT NOT NULL,
        text TEXT NOT NULL,
        analysis TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS nodes(
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        qualified_name TEXT NOT NULL DEFAULT '',
        kind TEXT NOT NULL,
        language TEXT NOT NULL,
        path TEXT NOT NULL,
        start_line INTEGER NOT NULL,
        end_line INTEGER NOT NULL,
        signature TEXT NOT NULL DEFAULT '',
        doc TEXT NOT NULL DEFAULT '',
        sig_hash TEXT NOT NULL DEFAULT '',
        body_hash TEXT NOT NULL DEFAULT '',
        exported INTEGER NOT NULL DEFAULT 0,
        data TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS nodes_name ON nodes(name COLLATE NOCASE);
    CREATE INDEX IF NOT EXISTS nodes_qname ON nodes(qualified_name COLLATE NOCASE);
    CREATE INDEX IF NOT EXISTS nodes_path_span ON nodes(path, start_line, end_line);
    CREATE INDEX IF NOT EXISTS nodes_kind ON nodes(kind, language);

    CREATE TABLE IF NOT EXISTS edges(
        owner_file TEXT NOT NULL,
        source TEXT NOT NULL,
        target TEXT NOT NULL,
        kind TEXT NOT NULL,
        confidence TEXT NOT NULL,
        evidence_path TEXT NOT NULL,
        start_line INTEGER NOT NULL,
        data TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS edges_owner ON edges(owner_file);
    CREATE INDEX IF NOT EXISTS edges_source ON edges(source, kind);
    CREATE INDEX IF NOT EXISTS edges_target ON edges(target, kind);
    CREATE INDEX IF NOT EXISTS edges_kind ON edges(kind);

    CREATE TABLE IF NOT EXISTS unresolved(
        owner_file TEXT NOT NULL,
        source TEXT NOT NULL,
        query TEXT NOT NULL,
        kind TEXT NOT NULL,
        data TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS unresolved_owner ON unresolved(owner_file);
    CREATE INDEX IF NOT EXISTS unresolved_source ON unresolved(source);

    CREATE VIRTUAL TABLE IF NOT EXISTS text_search USING fts5(
        node_id UNINDEXED,
        path UNINDEXED,
        line UNINDEXED,
        symbol,
        heading,
        body,
        tokenize='unicode61'
    );
    CREATE TABLE IF NOT EXISTS text_refs(path TEXT NOT NULL, row_id INTEGER PRIMARY KEY);
    CREATE INDEX IF NOT EXISTS text_refs_path ON text_refs(path);

    CREATE TABLE IF NOT EXISTS symbol_vectors(
        node_id TEXT PRIMARY KEY,
        path TEXT NOT NULL,
        card_hash TEXT NOT NULL,
        dims INTEGER NOT NULL,
        vector BLOB NOT NULL
    );
    CREATE INDEX IF NOT EXISTS symbol_vectors_path ON symbol_vectors(path);

    CREATE TABLE IF NOT EXISTS memory_vectors(
        mem_id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        text_hash TEXT NOT NULL,
        dims INTEGER NOT NULL,
        vector BLOB NOT NULL
    );
    CREATE VIRTUAL TABLE IF NOT EXISTS memory_search USING fts5(
        mem_id UNINDEXED,
        kind UNINDEXED,
        title,
        body,
        anchors,
        tokenize='unicode61'
    );

    CREATE TABLE IF NOT EXISTS context_cache(
        cache_key TEXT PRIMARY KEY,
        revision INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        payload TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS revisions(
        revision INTEGER PRIMARY KEY,
        indexed_at INTEGER NOT NULL,
        data TEXT NOT NULL
    );
";

const DROP_OLD_TABLES: &str = r"
    DROP TABLE IF EXISTS files;
    DROP TABLE IF EXISTS nodes;
    DROP TABLE IF EXISTS edges;
    DROP TABLE IF EXISTS unresolved;
    DROP TABLE IF EXISTS text_search;
    DROP TABLE IF EXISTS text_refs;
    DROP TABLE IF EXISTS symbol_vectors;
    DROP TABLE IF EXISTS memory_vectors;
    DROP TABLE IF EXISTS memory_search;
    DROP TABLE IF EXISTS context_cache;
    DROP TABLE IF EXISTS revisions;
";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub exclude: Vec<String>,
    pub max_file_bytes: u64,
    pub auto_update: bool,
    pub semantic_search: bool,
    pub stable_symbol_vectors: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            exclude: Vec::new(),
            max_file_bytes: 1_048_576,
            auto_update: true,
            semantic_search: true,
            stable_symbol_vectors: false,
        }
    }
}

impl Config {
    pub fn read(root: &Path) -> Result<Self> {
        validate_index_dir(root)?;
        let path = index_dir(root).join("config.json");
        match path.symlink_metadata() {
            Ok(info) if !info.is_file() || info.is_symlink() || is_reparse_point(&info) => {
                bail!(".codeatlas/config.json must be a regular file");
            }
            Ok(_) => Ok(serde_json::from_slice(&fs::read(path)?)
                .context("Invalid .codeatlas/config.json")?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn write(&self, root: &Path) -> Result<()> {
        validate_index_dir(root)?;
        exports::atomic_json(&index_dir(root).join("config.json"), self)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Progress {
    pub phase: String,
    pub current: usize,
    pub total: usize,
    pub message: String,
}

pub struct IndexJob<'a> {
    pub cancelled: &'a AtomicBool,
    pub progress: &'a dyn Fn(Progress),
    pub rebuild: bool,
}

impl IndexJob<'_> {
    fn stop_if_cancelled(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            bail!("Indexing cancelled");
        }
        Ok(())
    }

    fn report(&self, phase: &str, current: usize, total: usize, message: &str) {
        (self.progress)(Progress {
            phase: phase.into(),
            current,
            total,
            message: message.into(),
        });
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SymbolChanges {
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub signature_changed: Vec<String>,
    #[serde(default)]
    pub body_changed: Vec<String>,
    #[serde(default)]
    pub removed: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Change {
    pub revision: u64,
    #[serde(default)]
    pub analyzer_version: u32,
    pub indexed_at: u64,
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
    pub parsed: usize,
    #[serde(default)]
    pub embedded_symbols: usize,
    pub files: usize,
    pub symbols: usize,
    pub edges: usize,
    pub unresolved: usize,
    pub duration_ms: u64,
    pub paths: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub symbol_changes: SymbolChanges,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub dependency_cycles: Vec<Vec<String>>,
    #[serde(default)]
    pub possibly_unreferenced_symbols: Vec<String>,
    #[serde(default)]
    pub architecture: BTreeMap<String, Vec<String>>,
}

#[derive(Clone)]
struct StoredFileMeta {
    hash: String,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: u32,
    language: String,
}

struct DiscoveredFile {
    relative: String,
    path: PathBuf,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: u32,
}

enum InspectedFile {
    SkipBinary,
    UnchangedStatUpdate {
        relative: String,
        size: u64,
        mtime_sec: i64,
        mtime_nsec: u32,
    },
    Parsed {
        relative: String,
        hash: String,
        size: u64,
        mtime_sec: i64,
        mtime_nsec: u32,
        export_hash: String,
        text: String,
        analysis: Analysis,
        analysis_json: String,
        was_new: bool,
        changed: bool,
    },
}

pub fn update(root: &Path, job: IndexJob<'_>) -> Result<Change> {
    let started = Instant::now();
    let root = project_root(root)?;
    validate_index_dir(&root)?;
    let dir = index_dir(&root);
    let git_warning = crate::git::initialize(&root)?;
    fs::create_dir_all(&dir)?;
    let inner_gitignore = dir.join(".gitignore");
    if !inner_gitignore.exists() {
        let _ = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&inner_gitignore)
            .and_then(|mut f| {
                std::io::Write::write_all(&mut f, exports::DOT_CODEATLAS_GITIGNORE.as_bytes())
            });
    }
    let lock_path = dir.join("writer.lock");
    reject_link(&lock_path)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    loop {
        job.stop_if_cancelled()?;
        if FileExt::try_lock_exclusive(&lock)? {
            break;
        }
        job.report("scanning", 0, 0, "Waiting for another index update");
        std::thread::sleep(Duration::from_millis(100));
    }

    let config = Config::read(&root)?;
    if !dir.join("config.json").exists() {
        config.write(&root)?;
    }
    let database = dir.join("index.db");
    reject_link(&database)?;
    let mut db = Connection::open(database)?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.pragma_update(None, "temp_store", "MEMORY")?;
    db.pragma_update(None, "secure_delete", "ON")?;

    let previous_version =
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    let schema_migrated = previous_version != 0 && previous_version != SCHEMA_VERSION;
    let force_rebuild = job.rebuild || schema_migrated;

    let txn = db.transaction()?;
    if schema_migrated {
        txn.execute_batch(DROP_OLD_TABLES)?;
    }
    txn.execute_batch(SCHEMA)?;
    txn.pragma_update(None, "user_version", SCHEMA_VERSION)?;

    let previous = last_change(&txn)?.unwrap_or_default();
    let old = previous_files(&txn)?;
    let upgrade_analysis =
        previous.revision > 0 && previous.analyzer_version < atlas_engine::ANALYZER_VERSION;
    let needs_analysis = |path: &str| {
        force_rebuild
            || (upgrade_analysis
                && if previous.analyzer_version == 0 {
                    atlas_engine::uses_prisma_analysis(path)
                } else if previous.analyzer_version == 1 {
                    atlas_engine::uses_v2_analysis(path)
                        || atlas_engine::uses_v3_analysis(
                            path,
                            old.get(path).map(|m| m.language.as_str()),
                        )
                        || atlas_engine::uses_v4_analysis(path)
                } else if previous.analyzer_version == 2 {
                    atlas_engine::uses_v3_analysis(path, old.get(path).map(|m| m.language.as_str()))
                        || atlas_engine::uses_v4_analysis(path)
                } else {
                    atlas_engine::uses_v4_analysis(path)
                })
    };
    let now_sec = now();

    job.report("scanning", 0, 0, "Checking project files");
    let (discovered, mut warnings) = discover(&root, &config, &job)?;
    if let Some(warning) = &git_warning {
        warnings.insert(0, warning.clone());
    }
    let total = discovered.len();
    let mut change = Change {
        warnings,
        analyzer_version: atlas_engine::ANALYZER_VERSION,
        ..Change::default()
    };

    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    for item in discovered {
        if item.size > config.max_file_bytes {
            continue;
        }
        if !needs_analysis(&item.relative) {
            if let Some(prev) = old.get(&item.relative) {
                // Racy-clean stat skip: if mtime & size match and mtime is > 2s old, skip open/hash!
                let safe_age =
                    item.mtime_sec > 0 && now_sec.saturating_sub(item.mtime_sec as u64) > 2;
                if safe_age
                    && prev.size == item.size
                    && prev.mtime_sec == item.mtime_sec
                    && prev.mtime_nsec == item.mtime_nsec
                {
                    seen.insert(item.relative);
                    continue;
                }
            }
        }
        candidates.push(item);
    }

    job.report(
        "indexing",
        0,
        candidates.len().max(total),
        "Analyzing changed files",
    );
    let cancelled_flag = job.cancelled;
    let inspected_results: Result<Vec<InspectedFile>> = candidates
        .into_par_iter()
        .map(|item| {
            if cancelled_flag.load(Ordering::Relaxed) {
                bail!("Indexing cancelled");
            }
            let bytes = match read_file(&item.path, config.max_file_bytes) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => return Ok(InspectedFile::SkipBinary),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(InspectedFile::SkipBinary)
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("Could not index {}", item.relative))
                }
            };
            let Some(raw_text) = decode(&bytes) else {
                return Ok(InspectedFile::SkipBinary);
            };
            let hash = blake3::hash(&bytes).to_hex().to_string();
            let old_entry = old.get(&item.relative);
            let changed = old_entry.is_none_or(|prev| prev.hash != hash);
            if !needs_analysis(&item.relative) && !changed {
                return Ok(InspectedFile::UnchangedStatUpdate {
                    relative: item.relative,
                    size: item.size,
                    mtime_sec: item.mtime_sec,
                    mtime_nsec: item.mtime_nsec,
                });
            }
            let text = privacy::redact(&raw_text);
            let analysis = atlas_engine::analyze(&item.relative, &text);
            let export_hash = compute_export_hash(&analysis);
            let analysis_json = serde_json::to_string(&analysis)?;
            Ok(InspectedFile::Parsed {
                relative: item.relative,
                hash,
                size: item.size,
                mtime_sec: item.mtime_sec,
                mtime_nsec: item.mtime_nsec,
                export_hash,
                text,
                analysis,
                analysis_json,
                was_new: old_entry.is_none(),
                changed,
            })
        })
        .collect();

    let inspected = inspected_results?;
    let mut touched_paths_for_diff: BTreeMap<String, Vec<Node>> = BTreeMap::new();

    {
        let mut update_stat = txn.prepare_cached(
            "UPDATE files SET size = ?1, mtime_sec = ?2, mtime_nsec = ?3 WHERE path = ?4",
        )?;
        for entry in inspected {
            job.stop_if_cancelled()?;
            match entry {
                InspectedFile::SkipBinary => {}
                InspectedFile::UnchangedStatUpdate {
                    relative,
                    size,
                    mtime_sec,
                    mtime_nsec,
                } => {
                    seen.insert(relative.clone());
                    update_stat.execute(params![size as i64, mtime_sec, mtime_nsec, relative])?;
                }
                InspectedFile::Parsed {
                    relative,
                    hash,
                    size,
                    mtime_sec,
                    mtime_nsec,
                    export_hash,
                    text,
                    analysis,
                    analysis_json,
                    was_new,
                    changed,
                } => {
                    seen.insert(relative.clone());
                    touched_paths_for_diff.insert(relative.clone(), analysis.nodes.clone());
                    store_file(
                        &txn,
                        &relative,
                        &hash,
                        size,
                        mtime_sec,
                        mtime_nsec,
                        &export_hash,
                        &text,
                        &analysis,
                        &analysis_json,
                    )?;
                    change.parsed += 1;
                    if was_new {
                        change.added += 1;
                        change
                            .paths
                            .entry("added".into())
                            .or_default()
                            .push(relative);
                    } else if changed || force_rebuild {
                        change.modified += 1;
                        change
                            .paths
                            .entry("modified".into())
                            .or_default()
                            .push(relative);
                    }
                }
            }
        }
    }

    let removed_paths: Vec<String> = old
        .keys()
        .filter(|path| !seen.contains(*path))
        .cloned()
        .collect();
    for path in &removed_paths {
        job.stop_if_cancelled()?;
        touched_paths_for_diff.entry(path.clone()).or_default();
        delete_text(&txn, path)?;
        txn.execute("DELETE FROM files WHERE path = ?1", [path])?;
        txn.execute("DELETE FROM symbol_vectors WHERE path = ?1", [path])?;
        change.removed += 1;
        change
            .paths
            .entry("removed".into())
            .or_default()
            .push(path.clone());
    }

    let first = previous.revision == 0 || schema_migrated;
    // A mode transition rewrites every vector in this transaction, even when
    // the source tree hasn't changed. A failed transition rolls back together.
    let vector_mode_changed = config.semantic_search
        && txn
            .query_row("SELECT card_hash FROM symbol_vectors LIMIT 1", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()?
            .is_some_and(|hash| hash.starts_with("single:") != config.stable_symbol_vectors);
    if vector_mode_changed && !semantic::is_semantic_available() {
        bail!("Changing symbol vector mode requires the local semantic model");
    }
    if !first
        && !vector_mode_changed
        && change.parsed + change.removed == 0
        && !force_rebuild
        && !upgrade_analysis
    {
        txn.commit()?;
        if exports::published_revision(&root) != Some(previous.revision) {
            exports::publish(&root, &db, &previous)?;
        }
        let unchanged = Change {
            added: 0,
            modified: 0,
            removed: 0,
            parsed: 0,
            embedded_symbols: 0,
            paths: BTreeMap::new(),
            symbol_changes: SymbolChanges::default(),
            architecture: BTreeMap::new(),
            duration_ms: started.elapsed().as_millis() as u64,
            warnings: change.warnings,
            ..previous
        };
        job.report("ready", total, total, "Index is current");
        return Ok(unchanged);
    }

    // Compute exact AST symbol-level diffs for touched/removed files BEFORE replacing `nodes`
    if !first {
        change.symbol_changes = compute_symbol_changes(&txn, &touched_paths_for_diff)?;
    }

    job.stop_if_cancelled()?;
    job.report("indexing", total, total, "Resolving project relationships");
    let analyses = all_analyses(&txn)?;
    let (nodes, edges, unresolved) = relationships(&analyses, &job)?;
    change.dependency_cycles = dependency_cycles(&edges);
    change.possibly_unreferenced_symbols = unreferenced(&nodes, &edges, &unresolved);
    change.architecture = architecture_changes(&txn, &edges)?;
    replace_graph(&txn, &nodes, &edges, &unresolved, &job)?;

    // Incrementally embed only new/changed symbols with our bundled local ONNX INT8 model
    if config.semantic_search && semantic::is_semantic_available() {
        let mut callees_by_source: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for edge in &edges {
            if matches!(
                edge.kind.as_str(),
                "call" | "database" | "api_client" | "route"
            ) {
                if let Some(target_node) = nodes.get(&edge.target) {
                    callees_by_source
                        .entry(edge.source.clone())
                        .or_default()
                        .push(target_node.name.clone());
                }
            }
        }
        change.embedded_symbols = semantic::sync_symbol_vectors_with_mode(
            &txn,
            &nodes,
            &callees_by_source,
            config.stable_symbol_vectors,
            job.cancelled,
            |done, total_pending| {
                job.report(
                    "embedding",
                    done,
                    total_pending,
                    &format!("Embedding symbols ({done}/{total_pending})"),
                );
            },
        )?;
        if vector_mode_changed && txn.query_row(
            "SELECT EXISTS(SELECT 1 FROM symbol_vectors WHERE (card_hash LIKE 'single:%') != ?1)",
            [config.stable_symbol_vectors], |row| row.get::<_, bool>(0)
        )? {
            bail!("Incomplete symbol vector mode change");
        }
    }

    change.files = analyses.len();
    change.symbols = nodes
        .values()
        .filter(|node| !matches!(node.kind.as_str(), "file" | "module"))
        .count();
    change.edges = edges.len();
    change.unresolved = unresolved.len();
    // Index-only cleanup retains the manifest and session watermarks. Reusing
    // revision 1 can suppress newly indexed code or memory in existing sessions.
    let base = if previous.revision == 0 {
        exports::published_revision(&root).unwrap_or(0)
    } else {
        previous.revision
    };
    change.revision = base + 1;
    change.indexed_at = now();
    change.duration_ms = started.elapsed().as_millis() as u64;

    txn.execute("DELETE FROM context_cache", [])?;
    txn.execute(
        "INSERT INTO revisions VALUES (?1, ?2, ?3)",
        params![
            change.revision,
            change.indexed_at,
            serde_json::to_string(&change)?,
        ],
    )?;
    job.stop_if_cancelled()?;
    txn.commit()?;

    let _ = memory::sync_memory_index(&mut db, &root);
    exports::publish(&root, &db, &change)?;
    job.report(
        "ready",
        total,
        total,
        git_warning.as_deref().unwrap_or("Index updated"),
    );
    Ok(change)
}

fn compute_export_hash(analysis: &Analysis) -> String {
    let mut hasher = blake3::Hasher::new();
    for node in &analysis.nodes {
        if node.kind == "file" {
            continue;
        }
        hasher.update(node.id.as_bytes());
        hasher.update(b"|");
        hasher.update(node.metadata.get("sig_hash").map_or(b"", String::as_bytes));
        hasher.update(b"\n");
    }
    hasher.finalize().to_hex()[..16].to_string()
}

fn compute_symbol_changes(
    txn: &Transaction<'_>,
    touched: &BTreeMap<String, Vec<Node>>,
) -> Result<SymbolChanges> {
    let mut diff = SymbolChanges::default();
    let mut stmt = txn.prepare_cached(
        "SELECT id, name, kind, sig_hash, body_hash FROM nodes
         WHERE path = ?1 AND kind NOT IN ('file', 'module', 'external_dependency')",
    )?;

    for (path, new_nodes) in touched {
        let mut old_map: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
        let rows = stmt.query_map([path], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (id, name, kind, sig, body) = row?;
            old_map.insert(id, (name, kind, sig, body));
        }

        let mut seen_new = BTreeSet::new();
        for node in new_nodes {
            if matches!(
                node.kind.as_str(),
                "file" | "module" | "external_dependency"
            ) {
                continue;
            }
            seen_new.insert(node.id.as_str());
            let label = format!("{}:{} ({})", path, node.name, node.kind);
            let new_sig = node.metadata.get("sig_hash").map_or("", String::as_str);
            let new_body = node.metadata.get("body_hash").map_or("", String::as_str);
            match old_map.get(&node.id) {
                None => diff.added.push(label),
                Some((_, _, old_sig, old_body)) => {
                    if !new_sig.is_empty() && old_sig != new_sig {
                        diff.signature_changed.push(label);
                    } else if !new_body.is_empty() && old_body != new_body {
                        diff.body_changed.push(label);
                    }
                }
            }
        }
        for (old_id, (old_name, old_kind, _, _)) in &old_map {
            if !seen_new.contains(old_id.as_str()) {
                diff.removed.push(format!("{path}:{old_name} ({old_kind})"));
            }
        }
    }
    Ok(diff)
}

pub(crate) fn reject_link(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(info) if !info.is_file() || info.is_symlink() || is_reparse_point(&info) => {
            bail!("Expected a regular index file at {}", path.display());
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn last_change(db: &Connection) -> Result<Option<Change>> {
    let row = db
        .query_row(
            "SELECT data FROM revisions ORDER BY revision DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    row.map(|data| serde_json::from_str(&data).map_err(Into::into))
        .transpose()
}

fn previous_files(txn: &Transaction<'_>) -> Result<BTreeMap<String, StoredFileMeta>> {
    let mut stmt =
        txn.prepare("SELECT path, hash, size, mtime_sec, mtime_nsec, language FROM files")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            StoredFileMeta {
                hash: row.get(1)?,
                size: row.get::<_, i64>(2)?.max(0) as u64,
                mtime_sec: row.get(3)?,
                mtime_nsec: row.get::<_, i64>(4)?.max(0) as u32,
                language: row.get(5)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn discover(
    root: &Path,
    config: &Config,
    job: &IndexJob<'_>,
) -> Result<(Vec<DiscoveredFile>, Vec<String>)> {
    let mut overrides = OverrideBuilder::new(root);
    for pattern in &config.exclude {
        let pattern = pattern.trim_start_matches('!');
        if !pattern.is_empty() {
            overrides.add(&format!("!{pattern}"))?;
        }
    }
    let mut walker = WalkBuilder::new(root);
    walker
        .hidden(false)
        .git_global(false)
        .require_git(false)
        .follow_links(false)
        .overrides(overrides.build()?)
        .filter_entry(|entry| {
            entry.depth() == 0
                || entry.file_type().is_some_and(|kind| {
                    !kind.is_symlink()
                        && !privacy::skip_entry(entry.path(), kind.is_dir())
                        && (!kind.is_dir()
                            || (!entry.path().join(".git").exists()
                                && entry.metadata().is_ok_and(|meta| !is_reparse_point(&meta))))
                })
        });
    let mut paths = Vec::new();
    let mut warnings = Vec::new();
    for entry in walker.build() {
        job.stop_if_cancelled()?;
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => return Err(err).context("Could not complete the project scan"),
        };
        if let Some(err) = entry.error() {
            warnings.push(err.to_string());
        }
        if entry.depth() == 0 || !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if is_reparse_point(&meta) {
            continue;
        }
        let size = meta.len();
        let (mtime_sec, mtime_nsec) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or((0i64, 0u32), |d| (d.as_secs() as i64, d.subsec_nanos()));
        let path = entry.into_path();
        let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
            continue;
        };
        let relative = relative.replace(std::path::MAIN_SEPARATOR, "/");
        paths.push(DiscoveredFile {
            relative,
            path,
            size,
            mtime_sec,
            mtime_nsec,
        });
    }
    paths.sort_unstable_by(|left, right| left.relative.cmp(&right.relative));
    Ok((paths, warnings))
}

pub(crate) fn read_file(path: &Path, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file()
        || metadata.is_symlink()
        || is_reparse_point(&metadata)
        || metadata.len() > max
    {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(path)?
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max).then_some(bytes))
}

fn decode(bytes: &[u8]) -> Option<String> {
    if let Some(content) = bytes
        .strip_prefix(&[0xff, 0xfe])
        .or_else(|| bytes.strip_prefix(&[0xfe, 0xff]))
    {
        if content.len() % 2 != 0 {
            return None;
        }
        let little = bytes[0] == 0xff;
        let units = content
            .chunks_exact(2)
            .map(|chunk| {
                if little {
                    u16::from_le_bytes([chunk[0], chunk[1]])
                } else {
                    u16::from_be_bytes([chunk[0], chunk[1]])
                }
            })
            .collect::<Vec<_>>();
        return String::from_utf16(&units)
            .ok()
            .filter(|text| !text.contains('\0'));
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if bytes.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let limited = text.chars().take(4096);
    if limited
        .filter(|&c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}'))
        .count()
        > 4
    {
        return None;
    }
    Some(text.to_owned())
}

fn delete_text(txn: &Transaction<'_>, path: &str) -> Result<()> {
    txn.execute(
        "DELETE FROM text_search WHERE rowid IN (SELECT row_id FROM text_refs WHERE path = ?1)",
        [path],
    )?;
    txn.execute("DELETE FROM text_refs WHERE path = ?1", [path])?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn store_file(
    txn: &Transaction<'_>,
    path: &str,
    hash: &str,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: u32,
    export_hash: &str,
    text: &str,
    analysis: &Analysis,
    analysis_json: &str,
) -> Result<()> {
    txn.execute(
        "INSERT OR REPLACE INTO files(path, hash, size, mtime_sec, mtime_nsec, export_hash, diagnostics_count, language, text, analysis)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            path,
            hash,
            size as i64,
            mtime_sec,
            mtime_nsec,
            export_hash,
            analysis.diagnostics.len() as i64,
            analysis.language,
            text,
            analysis_json,
        ],
    )?;
    delete_text(txn, path)?;

    let mut stmt = txn.prepare_cached(
        "INSERT INTO text_search(node_id, path, line, symbol, heading, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let mut offsets = txn.prepare_cached("INSERT INTO text_refs(path, row_id) VALUES (?1, ?2)")?;

    // 1. Index AST Symbol Documents (accurate symbol + signature + docstring + split terms)
    let mut has_symbols = false;
    for node in &analysis.nodes {
        if matches!(
            node.kind.as_str(),
            "file" | "module" | "external_dependency"
        ) {
            continue;
        }
        has_symbols = true;
        let qname = node
            .metadata
            .get("qualified_name")
            .map_or(node.name.as_str(), String::as_str);
        let sig = node
            .metadata
            .get("signature")
            .map_or(node.name.as_str(), String::as_str);
        let doc = node.metadata.get("doc").map_or("", String::as_str);
        let symbol_col = crate::query::searchable(&format!("{} {qname}", node.name));
        let heading_col = crate::query::searchable(&format!("{path} {sig}"));
        let body_col = crate::query::searchable(doc);
        stmt.execute(params![
            node.id,
            path,
            node.span.start_line,
            symbol_col,
            heading_col,
            body_col
        ])?;
        offsets.execute(params![path, txn.last_insert_rowid()])?;
    }

    // 2. Index 32-line source chunks for full-text string/comment/config coverage
    let lines = text.lines().collect::<Vec<_>>();
    let f_id = file_id(path);
    let path_heading = if has_symbols {
        String::new()
    } else {
        crate::query::searchable(path)
    };
    for (index, chunk) in lines.chunks(32).enumerate() {
        stmt.execute(params![
            &f_id,
            path,
            (index * 32 + 1) as u32,
            "",
            if index == 0 {
                path_heading.as_str()
            } else {
                ""
            },
            chunk
                .iter()
                .map(|line| crate::query::searchable(line))
                .collect::<Vec<_>>()
                .join("\n")
        ])?;
        offsets.execute(params![path, txn.last_insert_rowid()])?;
    }
    Ok(())
}

fn all_analyses(txn: &Transaction<'_>) -> Result<BTreeMap<String, Analysis>> {
    let mut stmt = txn.prepare("SELECT path, analysis FROM files ORDER BY path")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut files = BTreeMap::new();
    for row in rows {
        let (path, data) = row?;
        files.insert(path, serde_json::from_str(&data)?);
    }
    Ok(files)
}

pub(crate) fn module_for(path: &str) -> &str {
    let mut segments = path.split('/');
    let first = segments.next().unwrap_or(".");
    match (first, segments.next(), segments.next()) {
        (
            "src" | "apps" | "packages" | "crates" | "Assets" | "modules" | "cmd" | "internal"
            | "pkg",
            Some(second),
            Some(_),
        ) => {
            if first == "src" && second == "modules" {
                let offset = "src/modules/".len();
                if let Some((name, _)) = path[offset..].split_once('/') {
                    return &path[..offset + name.len()];
                }
            }
            &path[..first.len() + second.len() + 1]
        }
        (_, Some(_), _) => first,
        _ => ".",
    }
}

type Relations = (BTreeMap<String, Node>, Vec<Edge>, Vec<Reference>);

fn relationships(analyses: &BTreeMap<String, Analysis>, job: &IndexJob<'_>) -> Result<Relations> {
    let (resolved, unresolved) = atlas_engine::resolve(analyses);
    let mut nodes = BTreeMap::new();
    let mut edges = resolved;
    for (path, analysis) in analyses {
        job.stop_if_cancelled()?;
        let module = module_for(path);
        let id = module_id(module);
        nodes.entry(id.clone()).or_insert_with(|| Node {
            id: id.clone(),
            name: module.into(),
            kind: "module".into(),
            language: "mixed".into(),
            span: Span {
                path: module.into(),
                start_line: 1,
                end_line: 1,
            },
            metadata: BTreeMap::new(),
        });
        for node in &analysis.nodes {
            if node.kind == "file" {
                edges.push(Edge {
                    source: id.clone(),
                    target: node.id.clone(),
                    kind: "module_member".into(),
                    confidence: Confidence::Explicit,
                    evidence: node.span.clone(),
                    reason: "File belongs to this project directory".into(),
                    operation: None,
                });
            }
            nodes.insert(node.id.clone(), node.clone());
        }
        edges.extend(analysis.edges.iter().cloned());
    }
    let mut seen = BTreeSet::new();
    edges.retain(|edge| {
        nodes.contains_key(&edge.source)
            && nodes.contains_key(&edge.target)
            && seen.insert((
                edge.source.clone(),
                edge.target.clone(),
                edge.kind.clone(),
                edge.evidence.path.clone(),
                edge.evidence.start_line,
                edge.evidence.end_line,
                edge.operation,
            ))
    });
    let mut aggregate = BTreeMap::new();
    for edge in edges.iter().filter(|edge| {
        matches!(
            edge.kind.as_str(),
            "import" | "call" | "inherits" | "api_client" | "database" | "asset" | "references"
        )
    }) {
        let from = &nodes[&edge.source].span.path;
        let to = &nodes[&edge.target].span.path;
        if from == to {
            continue;
        }
        for (source, target, kind) in [
            (file_id(from), file_id(to), "file_dependency"),
            (
                module_id(module_for(from)),
                module_id(module_for(to)),
                "module_dependency",
            ),
        ] {
            if source == target || !nodes.contains_key(&source) || !nodes.contains_key(&target) {
                continue;
            }
            let key = (source.clone(), target.clone(), kind);
            if aggregate
                .get(&key)
                .is_some_and(|old: &Edge| old.confidence != Confidence::Inferred)
            {
                continue;
            }
            aggregate.insert(
                key,
                Edge {
                    source,
                    target,
                    kind: kind.into(),
                    confidence: edge.confidence,
                    evidence: edge.evidence.clone(),
                    reason: format!("{}: {}", edge.kind, edge.reason),
                    operation: None,
                },
            );
        }
    }
    edges.extend(aggregate.into_values());
    Ok((nodes, edges, unresolved))
}

fn dependency_cycles(edges: &[Edge]) -> Vec<Vec<String>> {
    let mut outgoing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut incoming: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges
        .iter()
        .filter(|edge| edge.kind == "import" && edge.confidence != Confidence::Inferred)
    {
        let (Some(source), Some(target)) = (
            edge.source.strip_prefix("file:"),
            edge.target.strip_prefix("file:"),
        ) else {
            continue;
        };
        outgoing.entry(source).or_default().push(target);
        incoming.entry(target).or_default().push(source);
    }
    let mut visited = BTreeSet::new();
    let mut ordered = Vec::new();
    for &start in outgoing.keys() {
        let mut stack = vec![(start, false)];
        while let Some((node, finish)) = stack.pop() {
            if finish {
                ordered.push(node);
            } else if visited.insert(node) {
                stack.push((node, true));
                if let Some(children) = outgoing.get(node) {
                    stack.extend(children.iter().map(|&child| (child, false)));
                }
            }
        }
    }
    visited.clear();
    let mut cycles = Vec::new();
    for start in ordered.into_iter().rev() {
        let mut component = Vec::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if visited.insert(node) {
                component.push(node.to_owned());
                if let Some(parents) = incoming.get(node) {
                    stack.extend(parents);
                }
            }
        }
        if component.len() > 1 {
            component.sort_unstable();
            cycles.push(component);
            if cycles.len() == 100 {
                break;
            }
        }
    }
    cycles
}

fn architecture_changes(
    txn: &Transaction<'_>,
    edges: &[Edge],
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut stmt = txn.prepare(
        "SELECT source, target, kind FROM edges WHERE kind IN ('module_dependency','route','entry_point')",
    )?;
    let previous = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<BTreeSet<(String, String, String)>>>()?;
    let current = edges
        .iter()
        .filter(|edge| {
            matches!(
                edge.kind.as_str(),
                "module_dependency" | "route" | "entry_point"
            )
        })
        .map(|edge| (edge.source.clone(), edge.target.clone(), edge.kind.clone()))
        .collect::<BTreeSet<_>>();
    let mut changes = BTreeMap::new();
    for (label, difference) in [
        ("added", current.difference(&previous)),
        ("removed", previous.difference(&current)),
    ] {
        let rows = difference
            .map(|(source, target, kind)| format!("{source} → {target} ({kind})"))
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            changes.insert(label.into(), rows);
        }
    }
    Ok(changes)
}

fn unreferenced(
    nodes: &BTreeMap<String, Node>,
    edges: &[Edge],
    unresolved: &[Reference],
) -> Vec<String> {
    let targets = edges
        .iter()
        .filter(|edge| !matches!(edge.kind.as_str(), "contains" | "module_member"))
        .map(|edge| edge.target.as_str())
        .collect::<BTreeSet<_>>();
    let pending = unresolved
        .iter()
        .filter(|item| item.kind == "call")
        .map(|item| item.query.rsplit('.').next().unwrap_or(&item.query))
        .collect::<BTreeSet<_>>();
    nodes
        .values()
        .filter(|node| {
            matches!(node.kind.as_str(), "function" | "method")
                && !node.metadata.contains_key("exported")
                && !targets.contains(node.id.as_str())
                && !pending.contains(node.name.as_str())
                && !node.name.starts_with("test")
                && !matches!(
                    node.name.as_str(),
                    "main" | "_ready" | "_process" | "Awake" | "Start" | "Update" | "onCreate"
                )
        })
        .take(100)
        .map(|node| node.id.clone())
        .collect()
}

fn replace_graph(
    txn: &Transaction<'_>,
    nodes: &BTreeMap<String, Node>,
    edges: &[Edge],
    unresolved: &[Reference],
    job: &IndexJob<'_>,
) -> Result<()> {
    txn.execute_batch("DELETE FROM nodes; DELETE FROM edges; DELETE FROM unresolved;")?;
    let mut node_stmt = txn.prepare_cached(
        "INSERT INTO nodes(id, name, qualified_name, kind, language, path, start_line, end_line, signature, doc, sig_hash, body_hash, exported, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    for node in nodes.values() {
        job.stop_if_cancelled()?;
        let qname = node
            .metadata
            .get("qualified_name")
            .map_or(node.name.as_str(), String::as_str);
        let sig = node.metadata.get("signature").map_or("", String::as_str);
        let doc = node.metadata.get("doc").map_or("", String::as_str);
        let sig_hash = node.metadata.get("sig_hash").map_or("", String::as_str);
        let body_hash = node.metadata.get("body_hash").map_or("", String::as_str);
        let exported = i64::from(node.metadata.contains_key("exported"));
        node_stmt.execute(params![
            node.id,
            node.name,
            qname,
            node.kind,
            node.language,
            node.span.path,
            node.span.start_line,
            node.span.end_line,
            sig,
            doc,
            sig_hash,
            body_hash,
            exported,
            serde_json::to_string(node)?
        ])?;
    }
    let mut edge_stmt = txn.prepare_cached(
        "INSERT INTO edges(owner_file, source, target, kind, confidence, evidence_path, start_line, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for edge in edges {
        job.stop_if_cancelled()?;
        let confidence = match edge.confidence {
            Confidence::Explicit => "explicit",
            Confidence::Resolved => "resolved",
            Confidence::Inferred => "inferred",
        };
        edge_stmt.execute(params![
            edge.evidence.path,
            edge.source,
            edge.target,
            edge.kind,
            confidence,
            edge.evidence.path,
            edge.evidence.start_line,
            serde_json::to_string(edge)?
        ])?;
    }
    let mut reference_stmt = txn.prepare_cached(
        "INSERT INTO unresolved(owner_file, source, query, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for reference in unresolved {
        reference_stmt.execute(params![
            reference.evidence.path,
            reference.source,
            reference.query,
            reference.kind,
            serde_json::to_string(reference)?
        ])?;
    }
    Ok(())
}
