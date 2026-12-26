use crate::{cleanup::regular, index_dir, validate_index_dir};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

// Even a read-only SQLite connection can create WAL sidecars. Read the published
// manifest and file header only. This is not an integrity check.
pub fn index_snapshot(root: &Path) -> Result<Value> {
    validate_index_dir(root)?;
    let dir = index_dir(root);
    let Some(meta) = regular(&dir, "index.db")? else {
        return Ok(json!({"state":"missing"}));
    };
    let mut header = [0; 16];
    fs::File::open(dir.join("index.db"))?.read_exact(&mut header)?;
    ensure!(
        &header == b"SQLite format 3\0" && meta.len() >= 512,
        "Invalid index header"
    );
    ensure!(
        regular(&dir, "manifest.json")?.is_some_and(|m| m.len() < 1024 * 1024),
        "Invalid manifest"
    );
    let m: Value = serde_json::from_reader(fs::File::open(dir.join("manifest.json"))?)?;
    ensure!(
        m["index"] == "index.db"
            && m["schema_version"] == atlas_contract::SCHEMA_VERSION
            && m["revision"].is_u64()
            && m["indexed_at"].as_u64().is_some_and(|s| s <= 253402300799)
            && m["files"].is_u64()
            && m["semantic_enabled"].is_boolean(),
        "Invalid manifest"
    );
    Ok(
        json!({"state":"present","revision":m["revision"],"indexed_at":m["indexed_at"],
        "files":m["files"],"semantic_enabled":m["semantic_enabled"],"bytes":meta.len()}),
    )
}

pub fn directory_access(root: &Path, test: bool) -> Result<Value> {
    validate_index_dir(root)?;
    let dir = index_dir(root);
    let target = if dir.try_exists()? {
        dir.as_path()
    } else {
        root
    };
    let state = if test {
        tempfile::NamedTempFile::new_in(target)?.close()?;
        "writable"
    } else if target.metadata()?.permissions().readonly() && !cfg!(windows) {
        "read_only"
    } else {
        "unknown"
    };
    Ok(json!({"path":target,"state":state}))
}
