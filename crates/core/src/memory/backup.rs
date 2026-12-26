//! Versioned, local memory snapshots. Client-supplied IDs never become file names.
use super::*;
use anyhow::ensure;
use fs4::fs_std::FileExt;
use std::io::Write;
use tempfile::NamedTempFile;

const KINDS: [&str; 3] = ["decision", "solved_bug", "known_issue"];
const RULES: &str = "conventions";
const PENDING: &str = "runtime/memory-restore.pending";
pub mod editor;

pub(super) fn regular_dir(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(m) => ensure!(
            m.is_dir() && !m.is_symlink() && !crate::is_reparse_point(&m),
            "Expected a regular directory at {}",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Serialize memory writers across Desktop, CLI and MCP without waiting on code analysis.
pub(super) fn lock(root: &Path) -> Result<fs::File> {
    validate_index_dir(root)?;
    regular_dir(&memory_dir(root))?;
    let dir = index_dir(root).join("runtime");
    regular_dir(&dir)?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("memory.lock");
    index::reject_link(&path)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    FileExt::lock_exclusive(&file)?;
    Ok(file)
}

pub(super) fn open_index(root: &Path) -> Result<Connection> {
    let path = index_dir(root).join("index.db");
    index::reject_link(&path)?;
    Ok(Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?)
}

fn valid(entry: &MemoryEntry) -> bool {
    KINDS.contains(&entry.kind.as_str())
        && matches!(entry.status.as_str(), "active" | "archived" | "deleted")
        && !entry.id.trim().is_empty()
        && entry.id != RULES
        && !entry.id.contains(char::is_control)
}

pub(super) fn local_entries(root: &Path) -> Result<Vec<MemoryEntry>> {
    let mut entries = BTreeMap::new();
    for kind in KINDS {
        let path = file_for_kind(&memory_dir(root), kind)?;
        index::reject_link(&path)?;
        if !path.try_exists()? {
            continue;
        }
        for (i, line) in BufReader::new(fs::File::open(&path)?).lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let raw: Value = serde_json::from_str(&line)
                .with_context(|| format!("Invalid {kind} JSONL at line {}", i + 1))?;
            let entry: MemoryEntry = checked_local(raw)
                .with_context(|| format!("Invalid {kind} JSONL at line {}", i + 1))?;
            ensure!(
                valid(&entry) && entry.kind == kind,
                "Invalid {kind} at line {}",
                i + 1
            );
            ensure!(
                entries.insert(entry.id.clone(), entry).is_none(),
                "Duplicate ID in {kind} at line {}",
                i + 1
            );
        }
    }
    Ok(entries.into_values().collect())
}

// Older records may omit defaulted fields. Never discard newer fields on rewrite.
fn checked_local<T: serde::de::DeserializeOwned + Serialize>(raw: Value) -> Result<T> {
    fn preserved(old: &Value, new: &Value) -> bool {
        match (old, new) {
            (Value::Object(a), Value::Object(b)) => a
                .iter()
                .all(|(k, v)| b.get(k).is_some_and(|n| preserved(v, n))),
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| preserved(x, y))
            }
            _ => old == new,
        }
    }
    let value: T = serde_json::from_value(raw.clone())?;
    ensure!(
        preserved(&raw, &serde_json::to_value(&value)?),
        "Unsupported memory fields"
    );
    Ok(value)
}

pub(super) fn local_conventions(root: &Path) -> Result<Conventions> {
    let path = memory_dir(root).join("conventions.json");
    index::reject_link(&path)?;
    if !path.try_exists()? {
        return Ok(Conventions::default());
    }
    checked_local(serde_json::from_slice(&fs::read(path)?)?).context("Invalid conventions.json")
}

#[derive(Clone, Default, PartialEq, Serialize)]
pub(super) struct Snapshot {
    pub(super) entries: Vec<MemoryEntry>,
    pub(super) conventions: Conventions,
}

impl Snapshot {
    pub(super) fn local(root: &Path) -> Result<Self> {
        validate_index_dir(root)?;
        regular_dir(&memory_dir(root))?;
        Ok(Self {
            entries: local_entries(root)?,
            conventions: local_conventions(root)?,
        })
    }

    fn digest(&self) -> Result<String> {
        Ok(blake3::hash(&serde_json::to_vec(self)?)
            .to_hex()
            .to_string())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    format_version: u32,
    created_at: u64,
    count: usize,
    entries: Vec<Value>,
    conventions: Value,
    checksum: String,
}

impl Backup {
    fn read(path: &Path) -> Result<Self> {
        index::reject_link(path)?;
        let file = fs::File::open(path)?;
        let data: Self =
            serde_json::from_reader(BufReader::new(file)).context("Invalid memory backup")?;
        ensure!(
            data.format_version == 1,
            "Unsupported backup version {}",
            data.format_version
        );
        Ok(data)
    }

    fn decode(&self, invalid: &mut Vec<String>) -> Result<Snapshot> {
        let mut snapshot = Snapshot::default();
        let mut ids = BTreeSet::new();
        for (i, raw) in self.entries.iter().enumerate() {
            match serde_json::from_value::<MemoryEntry>(raw.clone()) {
                Ok(e)
                    if valid(&e)
                        && ids.insert(e.id.clone())
                        && serde_json::to_value(&e)? == *raw =>
                {
                    snapshot.entries.push(e)
                }
                _ => invalid.push(format!("Entry {} is invalid or duplicated", i + 1)),
            }
        }
        match serde_json::from_value::<Conventions>(self.conventions.clone()) {
            Ok(c) if serde_json::to_value(&c)? == self.conventions => snapshot.conventions = c,
            _ => invalid.push("Invalid conventions".into()),
        }
        if self.count != self.entries.len() || self.checksum != snapshot.digest()? {
            invalid.push("Count or checksum mismatch".into());
        }
        Ok(snapshot)
    }
}

fn outside(root: &Path, destination: &Path) -> Result<PathBuf> {
    let folder = project_root(destination)?;
    ensure!(
        !folder.starts_with(root)
            && !folder.ancestors().any(|part| part
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(".codeatlas"))),
        "Choose a private folder outside this project and .codeatlas"
    );
    Ok(folder)
}

fn save(snapshot: &Snapshot, folder: &Path) -> Result<PathBuf> {
    let data = Backup {
        format_version: 1,
        created_at: now(),
        count: snapshot.entries.len(),
        entries: snapshot
            .entries
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?,
        conventions: serde_json::to_value(&snapshot.conventions)?,
        checksum: snapshot.digest()?,
    };
    let mut file = NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut file, &data)?;
    file.as_file().sync_all()?;
    let mut invalid = Vec::new();
    ensure!(
        Backup::read(file.path())?.decode(&mut invalid)? == *snapshot && invalid.is_empty(),
        "Backup verification failed"
    );
    let path = folder.join(format!(
        "codeatlas-memory-{}-{}.json",
        data.created_at,
        file.path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .trim_start_matches('.')
    ));
    file.persist_noclobber(&path)?;
    Ok(path)
}

pub fn export(root: &Path, destination: &Path) -> Result<Value> {
    let root = project_root(root)?;
    let folder = outside(&root, destination)?;
    validate_index_dir(&root)?;
    ensure!(index_dir(&root).is_dir(), "No project memory directory yet");
    let _guard = lock(&root)?;
    let snapshot = Snapshot::local(&root)?;
    let path = save(&snapshot, &folder)?;
    Ok(json!({"path":path, "count":snapshot.entries.len()}))
}

// Cleanup holds the writer and memory locks during the final check and export.
pub(crate) fn cleanup_memory(root: &Path, destination: Option<&Path>) -> Result<Value> {
    regular_dir(&index_dir(root).join("runtime"))?;
    let marker = index_dir(root).join(PENDING);
    index::reject_link(&marker)?;
    ensure!(
        !marker.try_exists()?,
        "Finish interrupted memory recovery first"
    );
    let snapshot = Snapshot::local(root)?;
    let c = &snapshot.conventions;
    let count = |kind: &str| {
        snapshot
            .entries
            .iter()
            .filter(|e| e.kind == kind && e.status == "active")
            .count()
    };
    let archived = snapshot
        .entries
        .iter()
        .filter(|e| e.status == "archived")
        .count()
        + c.archived_rules.len();
    let backup = destination
        .map(|folder| save(&snapshot, &outside(root, folder)?))
        .transpose()?;
    Ok(
        json!({"decisions":count("decision"),"solved":count("solved_bug"),"issues":count("known_issue"),
        "conventions":c.rules.len()+c.architecture_boundaries.len()+c.preferred_patterns.len(),
        "archived":archived,"backup":backup}),
    )
}

#[derive(Default, Serialize)]
struct Preview {
    pending: bool,
    created_at: u64,
    count: usize,
    new: Vec<String>,
    matching: Vec<String>,
    conflicts: Vec<Value>,
    local_only: Vec<String>,
    invalid: Vec<String>,
    token: String,
}

impl Preview {
    fn compare(&mut self, id: &str, current: Option<Value>, incoming: Value) {
        match current {
            None => self.new.push(id.into()),
            Some(value) if value == incoming => self.matching.push(id.into()),
            Some(value) => self
                .conflicts
                .push(json!({"id":id, "current":value, "incoming":incoming})),
        }
    }
}

fn inspect(root: &Path, file: &Path) -> Result<(Preview, Snapshot, Snapshot)> {
    let data = Backup::read(file)?;
    let local = Snapshot::local(root)?;
    regular_dir(&index_dir(root).join("runtime"))?;
    let marker = index_dir(root).join(PENDING);
    index::reject_link(&marker)?;
    let mut p = Preview {
        pending: marker.try_exists()?,
        created_at: data.created_at,
        count: data.count,
        ..Preview::default()
    };
    let incoming = data.decode(&mut p.invalid)?;
    let mut existing: BTreeMap<_, _> = local.entries.iter().map(|e| (e.id.as_str(), e)).collect();
    for e in &incoming.entries {
        let old = existing.remove(e.id.as_str());
        if old.is_some_and(|v| v.kind != e.kind) {
            p.invalid.push(format!("Kind changed for {}", e.id));
            continue;
        }
        p.compare(
            &e.id,
            old.map(serde_json::to_value).transpose()?,
            serde_json::to_value(e)?,
        );
    }
    p.local_only.extend(existing.into_keys().map(str::to_owned));
    if incoming.conventions != Conventions::default() {
        let current = (local.conventions != Conventions::default())
            .then(|| serde_json::to_value(&local.conventions))
            .transpose()?;
        p.compare(RULES, current, serde_json::to_value(&incoming.conventions)?);
    } else if local.conventions != Conventions::default() {
        p.local_only.push(RULES.into());
    }
    p.token = blake3::hash(&serde_json::to_vec(&(
        root,
        p.pending,
        super::mode::load(root)?.epoch,
        local.digest()?,
        &data,
    ))?)
    .to_hex()
    .to_string();
    Ok((p, local, incoming))
}

/// No lock creation, database connection, or writes during preview.
pub fn preview(root: &Path, file: &Path) -> Result<Value> {
    super::mode::require_enabled(&project_root(root)?)?;
    Ok(serde_json::to_value(
        inspect(&project_root(root)?, file)?.0,
    )?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choices {
    pub token: String,
    pub replace: Vec<String>,
    pub exact: bool,
}

fn merge(local: &Snapshot, incoming: Snapshot, choices: &Choices) -> Snapshot {
    if choices.exact {
        return incoming;
    }
    let mut entries: BTreeMap<_, _> = local
        .entries
        .iter()
        .cloned()
        .map(|e| (e.id.clone(), e))
        .collect();
    for entry in incoming.entries {
        if !entries.contains_key(&entry.id) || choices.replace.contains(&entry.id) {
            entries.insert(entry.id.clone(), entry);
        }
    }
    let conventions = if local.conventions == Conventions::default()
        || choices.replace.iter().any(|s| s == RULES)
    {
        incoming.conventions
    } else {
        local.conventions.clone()
    };
    Snapshot {
        entries: entries.into_values().collect(),
        conventions,
    }
}

struct Staged {
    path: PathBuf,
    next: NamedTempFile,
    original: Option<NamedTempFile>,
}

fn stage(path: PathBuf, bytes: &[u8]) -> Result<Staged> {
    let temp = |content: &[u8]| -> Result<NamedTempFile> {
        let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(content)?;
        file.as_file().sync_all()?;
        Ok(file)
    };
    let next = temp(bytes)?;
    let original = if path.try_exists()? {
        Some(temp(&fs::read(&path)?)?)
    } else {
        None
    };
    Ok(Staged {
        path,
        next,
        original,
    })
}

pub(super) fn commit_edit(root: &Path, before: &Snapshot, next: &Snapshot) -> Result<()> {
    ensure!(
        !index_dir(root).join(PENDING).try_exists()?,
        "Finish interrupted memory recovery before editing"
    );
    if before != next {
        let mut sorted = next.clone();
        sorted.entries.sort_by(|a, b| a.id.cmp(&b.id));
        publish(root, before, &sorted, |_| Ok(()))?;
    }
    Ok(())
}

fn publish(
    root: &Path,
    before: &Snapshot,
    after: &Snapshot,
    mut checkpoint: impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    let dir = memory_dir(root);
    fs::create_dir_all(&dir)?;
    let mut staged = Vec::new();
    for kind in KINDS {
        let rows = |s: &Snapshot| -> Result<Vec<u8>> {
            let mut data = Vec::new();
            for entry in s.entries.iter().filter(|e| e.kind == kind) {
                serde_json::to_writer(&mut data, entry)?;
                data.push(b'\n');
            }
            Ok(data)
        };
        let data = rows(after)?;
        if data != rows(before)? {
            staged.push(stage(file_for_kind(&dir, kind)?, &data)?);
        }
    }
    if before.conventions != after.conventions {
        staged.push(stage(
            dir.join("conventions.json"),
            &serde_json::to_vec_pretty(&after.conventions)?,
        )?);
    }
    // If the process exits between renames and SQLite commit, even a matching
    // backup must allow the user to finish synchronizing the index.
    let marker = index_dir(root).join(PENDING);
    let pending = marker.try_exists()?;
    if !pending {
        fs::create_dir_all(marker.parent().unwrap())?;
        fs::File::create_new(&marker)?.sync_all()?;
    }
    let mut undo = Vec::new();
    let result = (|| -> Result<()> {
        for Staged {
            path,
            next,
            original,
        } in staged
        {
            next.persist(&path)?;
            undo.push((path, original));
            checkpoint(undo.len())?;
        }
        ensure!(
            Snapshot::local(root)? == *after,
            "Restored files failed verification"
        );
        if crate::has_index(root) {
            let sync = || -> Result<()> {
                database(root)?;
                sync_locked(&mut open_index(root)?, root, true)
            };
            sync().context("Memory index sync failed")?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        let mut failed = false;
        for (path, original) in undo.into_iter().rev() {
            failed |= match original {
                Some(file) => file.persist(path).is_err(),
                None => fs::remove_file(path).is_err(),
            };
        }
        if failed {
            bail!("Rollback incomplete. Restore the safety copy. {err:#}");
        }
        if !pending {
            fs::remove_file(&marker)?;
        }
        bail!("Original files restored. {err:#}");
    }
    fs::remove_file(marker).context("Files restored but recovery marker could not be cleared")?;
    Ok(())
}

pub fn restore(root: &Path, file: &Path, folder: &Path, choices: Choices) -> Result<Value> {
    let root = project_root(root)?;
    let folder = outside(&root, folder)?;
    validate_index_dir(&root)?;
    let warning = crate::git::initialize(&root)?;
    let _guard = lock(&root)?;
    super::mode::require_enabled(&root)?;
    let (preview, local, incoming) = inspect(&root, file)?;
    ensure!(
        preview.invalid.is_empty(),
        "Invalid backup. No memory changed."
    );
    ensure!(
        choices.token == preview.token,
        "Memory or backup changed. Preview again."
    );
    ensure!(
        choices
            .replace
            .iter()
            .all(|id| preview.conflicts.iter().any(|c| c["id"] == *id)),
        "Unexpected conflict selection"
    );
    let merged = merge(&local, incoming, &choices);
    if merged == local && !preview.pending {
        return Ok(json!({"changed":false, "indexed":crate::has_index(&root)}));
    }
    let safety =
        save(&local, &folder).context("Could not create safety copy. No memory changed")?;
    if let Err(err) = publish(&root, &local, &merged, |_| Ok(())) {
        bail!(
            "Restore incomplete. {err:#}. Safety copy at {}",
            safety.display()
        );
    }
    Ok(
        json!({"changed":true, "safety":safety, "count":merged.entries.len(),
        "indexed":crate::has_index(&root), "warning":warning}),
    )
}

#[cfg(test)]
mod tests;
