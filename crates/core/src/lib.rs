pub mod budget;
pub mod delta;
mod exports;
pub mod flow;
pub mod format;
pub mod git;
pub mod handoff;
mod index;
pub mod memory;
mod privacy;
mod query;
pub mod semantic;
pub mod setup;

pub use budget::{count_tokens, ContextLevel};
pub use exports::{
    export_jsonl, install_agent_guide, write_benchmark, GuideInstall, GLOBAL_GUIDE, GUIDE,
};
pub use index::{update, Change, Config, IndexJob, Progress, SymbolChanges};
pub use query::{
    benchmark, build_context_pack, changes, context, get_node, graph, inspect_flow, inspect_path,
    metrics, overview, related, search, search_filtered, source, BenchmarkCase, ContextItem,
    ContextPack, ContextSession, GraphOptions, Hit, PathHop, Relation, ShortestPath,
};

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(ordinary) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\UNC\")) {
            return PathBuf::from(format!(r"\\{ordinary}"));
        }
        if let Some(ordinary) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            return PathBuf::from(ordinary);
        }
    }
    path
}

pub fn project_root(path: &Path) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .with_context(|| format!("Cannot open project {}", path.display()))?;
    if !canonical.is_dir() {
        bail!("Choose a project directory");
    }
    Ok(strip_windows_verbatim(canonical))
}

pub fn project_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn index_dir(root: &Path) -> PathBuf {
    root.join(".codeatlas")
}

pub fn has_index(root: &Path) -> bool {
    index_dir(root).join("index.db").is_file()
}

pub fn remove_index_dir(root: &Path) -> Result<bool> {
    let root = project_root(root)?;
    validate_index_dir(&root)?;
    let dir = index_dir(&root);
    match dir.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_dir() || meta.is_symlink() || is_reparse_point(&meta) {
                bail!("Refusing to remove non-regular .codeatlas entry");
            }
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("Could not remove {}", dir.display()))?;
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

pub fn watch_relevant(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        let mut segments = relative.components().peekable();
        while let Some(Component::Normal(name)) = segments.next() {
            let directory = segments.peek().is_some();
            if privacy::skip_entry(Path::new(name), directory)
                || (!directory && privacy::skip_entry(Path::new(name), true))
            {
                return false;
            }
        }
        true
    })
}

fn source_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for segment in Path::new(relative).components() {
        let Component::Normal(segment) = segment else {
            bail!("Expected a project-relative path");
        };
        path.push(segment);
        let metadata = path.symlink_metadata()?;
        if metadata.is_symlink() || is_reparse_point(&metadata) {
            bail!("Linked source files are skipped");
        }
    }
    if !path.is_file() {
        bail!("Expected an indexed source file");
    }
    Ok(path)
}

pub(crate) fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn validate_index_dir(root: &Path) -> Result<()> {
    match index_dir(root).symlink_metadata() {
        Ok(metadata)
            if !metadata.is_dir() || metadata.is_symlink() || is_reparse_point(&metadata) =>
        {
            bail!(".codeatlas must be a regular project directory")
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn database(root: &Path) -> Result<Connection> {
    validate_index_dir(root)?;
    let path = index_dir(root).join("index.db");
    if !path.is_file() {
        bail!("Project has no index. Run codeatlas index first");
    }
    let metadata = path.symlink_metadata()?;
    if metadata.is_symlink() || is_reparse_point(&metadata) {
        bail!("Index must be a regular file");
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(5))?;
    if db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?
        != atlas_contract::SCHEMA_VERSION
    {
        bail!("Index schema has changed. Run codeatlas index to rebuild it");
    }
    Ok(db)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
