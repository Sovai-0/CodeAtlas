//! Explicit, project-scoped cleanup. Never recurse into the user's data directory.
use crate::{index, index_dir, is_reparse_point, project_root, validate_index_dir};
use anyhow::{bail, ensure, Context, Result};
use fs4::fs_std::FileExt;
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

const INDEX: &[&str] = &[
    "index.db",
    "index.db-wal",
    "index.db-shm",
    "index.db-journal",
];

#[derive(Serialize)]
pub struct Preview {
    pub path: PathBuf,
    pub files: Vec<String>,
    pub token: String,
    pub counts: Option<serde_json::Value>,
}

fn directory(root: &Path) -> Result<PathBuf> {
    ensure!(
        root.is_absolute() && project_root(root)? == root,
        "Project path changed"
    );
    validate_index_dir(root)?;
    let dir = index_dir(root);
    ensure!(dir.try_exists()?, "No CodeAtlas data here");
    Ok(dir)
}

pub(crate) fn regular(dir: &Path, name: &str) -> Result<Option<fs::Metadata>> {
    let path = dir.join(name);
    for ancestor in path.parent().unwrap().ancestors().take_while(|a| *a != dir) {
        match ancestor.symlink_metadata() {
            Ok(m) => ensure!(
                m.is_dir() && !m.is_symlink() && !is_reparse_point(&m),
                "Unsafe folder {}",
                ancestor.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    index::reject_link(&path)?;
    match path.symlink_metadata() {
        Ok(m) => {
            ensure!(
                m.is_file() && !m.is_symlink() && !is_reparse_point(&m),
                "Unsafe file {name}"
            );
            Ok(Some(m))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn lock(dir: &Path, name: &str) -> Result<File> {
    regular(dir, name)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(name))?;
    ensure!(
        FileExt::try_lock_exclusive(&file)?,
        "Project busy ({name}). Retry when idle."
    );
    Ok(file)
}

pub fn preview(root: &Path) -> Result<Preview> {
    let dir = directory(root)?;
    let mut files = vec![];
    let mut hash = blake3::Hasher::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update(format!("{:?}", dir.metadata()?.created().ok()).as_bytes());
    for name in INDEX {
        if let Some(m) = regular(&dir, name)? {
            if *name == "index.db-shm" {
                ensure!(
                    m.len() % 32768 == 0,
                    "Unrecognized SQLite shared memory. Nothing removed."
                );
            }
            if m.len() > 0 && matches!(*name, "index.db-wal" | "index.db-journal") {
                let mut magic = [0; 4];
                File::open(dir.join(name))?.read_exact(&mut magic)?;
                let valid = match *name {
                    "index.db-wal" => matches!(u32::from_be_bytes(magic), 0x377f0682 | 0x377f0683),
                    _ => matches!(u32::from_be_bytes(magic), 0xd9d505f9 | 0),
                };
                ensure!(
                    valid,
                    "Unrecognized SQLite journal {name}. Nothing removed."
                );
            }
            hash.update(name.as_bytes());
            // A read-only SQLite connection updates shared-memory reader slots.
            // Only the DB and WAL carry persistent content.
            let modified = if *name == "index.db-shm" {
                None
            } else {
                Some(m.modified()?)
            };
            hash.update(format!("{:?}", (m.created().ok(), m.len(), modified)).as_bytes());
            files.push(name.to_string());
        }
    }
    if !files.is_empty() {
        ensure!(
            files[0] == "index.db",
            "Orphan SQLite journals. Inspect manually."
        );
        let mut header = [0; 100];
        File::open(dir.join("index.db"))?.read_exact(&mut header)?;
        ensure!(
            header.starts_with(b"SQLite format 3\0")
                && header[60..64] == atlas_contract::SCHEMA_VERSION.to_be_bytes(),
            "Unrecognized index. Nothing removed."
        );
        ensure!(
            regular(&dir, "manifest.json")?.is_some(),
            "Missing CodeAtlas manifest"
        );
        let manifest: serde_json::Value =
            serde_json::from_reader(File::open(dir.join("manifest.json"))?)?;
        ensure!(
            manifest["index"] == "index.db"
                && manifest["schema_version"] == atlas_contract::SCHEMA_VERSION,
            "Unrecognized manifest"
        );
        hash.update(&header);
    }
    Ok(Preview {
        path: dir,
        files,
        token: hash.finalize().to_hex().to_string(),
        counts: None,
    })
}

// Only exact application-owned names. Never expand a glob or remove a directory.
const DATA: &[&str] = &[
    "PROJECT.md",
    "ARCHITECTURE.md",
    "AGENT_GUIDE.md",
    "metrics/usage.json",
    "metrics/benchmark.json",
    "metrics/agent_benchmark.json",
    "context/modules/index.jsonl",
    "context/symbols/index.jsonl",
    "history/changes.jsonl",
    "runtime/sessions.jsonl",
    "runtime/locks.json",
    "runtime/tasks.jsonl",
    "runtime/memory-mode.json",
    "memory/decisions.jsonl",
    "memory/solved_bugs.jsonl",
    "memory/known_issues.jsonl",
    "memory/conventions.json",
    "manifest.json",
    "config.json",
];

pub fn full_preview(root: &Path) -> Result<Preview> {
    let mut plan = preview(root)?;
    plan.counts = Some(crate::memory::backup::cleanup_memory(root, None)?);
    let mut hash = blake3::Hasher::new();
    hash.update(b"full");
    hash.update(plan.token.as_bytes());
    for name in atlas_contract::GRAPH_KINDS
        .iter()
        .map(|k| format!("graphs/{k}.jsonl"))
        .chain(DATA.iter().map(|s| s.to_string()))
    {
        if let Some(meta) = regular(&plan.path, &name)? {
            hash.update(name.as_bytes());
            hash.update(&meta.len().to_le_bytes());
            std::io::copy(&mut File::open(plan.path.join(&name))?, &mut hash)?;
            plan.files.push(name);
        }
    }
    plan.token = hash.finalize().to_hex().to_string();
    Ok(plan)
}

pub fn delete_data(root: &Path, token: &str, folder: &Path) -> Result<PathBuf> {
    let dir = directory(root)?;
    let _writer = lock(&dir, "writer.lock")?;
    regular(&dir, "runtime/memory.lock")?;
    fs::create_dir_all(dir.join("runtime"))?;
    let _memory = lock(&dir, "runtime/memory.lock")?;
    let plan = full_preview(root)?;
    ensure!(
        !plan.files.is_empty() && plan.token == token,
        "Data changed. Preview again."
    );
    let exported = crate::memory::backup::cleanup_memory(root, Some(folder))?;
    let backup: PathBuf = serde_json::from_value(exported["backup"].clone())?;
    let finish = || -> Result<()> {
        ensure!(
            full_preview(root)?.token == token,
            "Data changed during export. Preview again."
        );
        remove(root, &plan)
    };
    finish().with_context(|| format!("Verified memory backup: {}", backup.display()))?;
    Ok(backup)
}

// On Windows deny existing and new readers/writers, including idle SQLite
// connections. Allow only renames/deletion while holding these handles.
fn reserve(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(4).custom_flags(0x00200000);
    }
    let file = options
        .open(path)
        .with_context(|| format!("Busy or inaccessible: {}", path.display()))?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && !is_reparse_point(&m) && !m.permissions().readonly(),
        "Protected file {}",
        path.display()
    );
    Ok(file)
}

#[cfg(unix)]
fn exclusive_db(root: &Path) -> Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open_with_flags(
        index_dir(root).join("index.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.busy_timeout(std::time::Duration::ZERO)?;
    db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")?;
    index::last_change(&db)?.context("No CodeAtlas revision")?;
    Ok(db)
}

pub fn clear(root: &Path, token: &str) -> Result<Vec<String>> {
    let dir = directory(root)?;
    let _writer = lock(&dir, "writer.lock")?;
    let _memory = regular(&dir, "runtime/memory.lock")?
        .map(|_| lock(&dir, "runtime/memory.lock"))
        .transpose()?;
    let plan = preview(root)?;
    ensure!(
        plan.token == token && !plan.files.is_empty(),
        "Index changed. Preview again."
    );
    remove(root, &plan)?;
    Ok(plan.files)
}

fn same_target(meta: &fs::Metadata, held: &fs::Metadata) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != (held.dev(), held.ino()) {
            return Ok(false);
        }
    }
    Ok(meta.is_file()
        && !meta.is_symlink()
        && !is_reparse_point(meta)
        && meta.created().ok() == held.created().ok()
        && meta.len() == held.len()
        && meta.modified()? == held.modified()?)
}

fn remove(root: &Path, plan: &Preview) -> Result<()> {
    let dir = &plan.path;
    #[cfg(unix)]
    let db = if plan.files.iter().any(|n| n == "index.db") {
        let target = regular(dir, "index.db")?.context("Database disappeared")?;
        let connection = exclusive_db(root).context("SQLite busy or unrecognized")?;
        Some((connection, target))
    } else {
        None
    };
    #[cfg(unix)]
    let files = {
        let mut names = plan.files.clone();
        // Taking SQLite's exclusive lock can create an empty WAL on Unix.
        // Move it with the DB so SQLite never leaves an orphan at the old path.
        if db.is_some() && !names.iter().any(|n| n == "index.db-wal") {
            if let Some(m) = regular(dir, "index.db-wal")? {
                ensure!(m.len() == 0, "WAL changed. Preview again.");
                names.push("index.db-wal".into());
            }
        }
        names
    };
    #[cfg(not(unix))]
    let files = plan.files.clone();
    let mut handles = Vec::new();
    for name in &files {
        let path = dir.join(name);
        let expected = regular(dir, name)?.context("File disappeared")?;
        let handle = reserve(&path)?;
        ensure!(same_target(&expected, &handle.metadata()?)?, "File changed");
        #[cfg(unix)]
        {
            // On macOS flock conflicts with our own SQLite byte-range lock.
            // Keep BEGIN EXCLUSIVE alive through all moves and verify its inode.
            if cfg!(target_os = "macos") && name == "index.db" {
                let (_, target) = db.as_ref().context("Missing SQLite lock")?;
                ensure!(same_target(target, &expected)?, "Database changed");
            } else {
                ensure!(
                    FileExt::try_lock_exclusive(&handle)?,
                    "Busy file {}",
                    path.display()
                );
            }
        }
        handles.push(handle);
    }
    ensure!(directory(root)? == *dir, "Data path changed");
    let stage = tempfile::Builder::new()
        .prefix(".cleanup-")
        .tempdir_in(dir)?
        .keep();
    let mut moved = 0;
    let result = (|| -> Result<()> {
        for (i, name) in files.iter().enumerate() {
            ensure!(
                directory(root)? == *dir && project_root(&stage)? == stage,
                "Cleanup path changed"
            );
            let meta = regular(dir, name)?.context("File disappeared")?;
            let held = handles[i].metadata()?;
            ensure!(same_target(&meta, &held)?, "Target changed: {name}");
            let target = stage.join(i.to_string());
            ensure!(!target.try_exists()?, "Unexpected staging file");
            fs::rename(dir.join(name), target).with_context(|| format!("Cannot move {name}"))?;
            moved += 1;
        }
        Ok(())
    })();
    if let Err(error) = result {
        for i in (0..moved).rev() {
            let name = &files[i];
            ensure!(
                directory(root)? == *dir
                    && regular(dir, name)?.is_none()
                    && project_root(&stage)? == stage,
                "Rollback blocked. Check {}",
                stage.display()
            );
            fs::rename(stage.join(i.to_string()), dir.join(name))
                .with_context(|| format!("Rollback incomplete. Check {}", stage.display()))?;
        }
        let _ = fs::remove_dir(&stage);
        bail!("Original files retained. {error:#}");
    }
    #[cfg(unix)]
    drop(db);
    for (i, handle) in handles.iter().enumerate() {
        let path = stage.join(i.to_string());
        ensure!(
            directory(root)? == *dir
                && project_root(&stage)? == stage
                && same_target(&path.symlink_metadata()?, &handle.metadata()?)?,
            "Cleanup interrupted. Inspect {}",
            stage.display()
        );
        fs::remove_file(path).with_context(|| {
            format!(
                "Removed from project, cleanup incomplete at {}",
                stage.display()
            )
        })?;
    }
    drop(handles);
    fs::remove_dir(&stage)
        .with_context(|| format!("Removed from project. Inspect {}", stage.display()))?;
    Ok(())
}
