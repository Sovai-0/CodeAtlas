//! Local, opt-in metadata only. No request objects or error messages cross this boundary.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, SyncSender},
        OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default, Serialize, Deserialize)]
struct History {
    enabled: bool,
    // Reject queued events from before a clear or a change in consent.
    since: u64,
    events: Vec<Event>,
}

#[derive(Serialize, Deserialize)]
struct Event {
    time: u64,
    operation: String,
    client: Option<String>,
    project: Option<PathBuf>,
    duration_us: u64,
    error: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

fn folder() -> Result<PathBuf> {
    let custom = env::var_os("CODEATLAS_CONFIG_DIR").filter(|s| !s.is_empty());
    let isolated = env::var_os("CODEATLAS_HOME_DIR").filter(|s| !s.is_empty());
    let base = if let Some(path) = custom {
        PathBuf::from(path)
    } else if let Some(home) = isolated {
        PathBuf::from(home).join(".codeatlas-local")
    } else if cfg!(windows) {
        PathBuf::from(env::var_os("LOCALAPPDATA").context("Local data unavailable")?)
            .join("CodeAtlas")
    } else {
        let home = crate::setup::user_home_dir().context("Home unavailable")?;
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/CodeAtlas")
        } else {
            home.join(".local/state/codeatlas")
        }
    };
    let dir = base.join("activity");
    ensure!(
        dir.is_absolute()
            && !dir
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
        "Invalid activity folder"
    );
    #[cfg(windows)]
    ensure!(
        !dir.to_string_lossy().starts_with(r"\\"),
        "Network activity directory not supported"
    );
    Ok(dir)
}

fn validate(dir: &Path) -> Result<()> {
    for p in dir.ancestors() {
        match p.symlink_metadata() {
            Ok(m) => {
                ensure!(
                    m.is_dir() && !m.is_symlink() && !crate::is_reparse_point(&m),
                    "Unsafe activity directory"
                );
                ensure!(
                    !p.join(".git").try_exists()? && !crate::has_index(p),
                    "Activity directory inside a project"
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn load(dir: &Path) -> Result<History> {
    let Some(m) = crate::cleanup::regular(dir, "state.json")? else {
        return Ok(History::default());
    };
    ensure!(m.len() <= 4 * 1024 * 1024, "Invalid history size");
    let h: History = serde_json::from_slice(&fs::read(dir.join("state.json"))?)?;
    ensure!(h.events.len() <= 200, "Invalid event count");
    Ok(h)
}

fn change(dir: &Path, action: &str, mut batch: Vec<Event>) -> Result<History> {
    validate(dir)?;
    if action == "read" {
        // An atomic rename can briefly deny concurrent readers on Windows.
        for _ in 0..3 {
            match load(dir) {
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => return other,
            }
        }
        return load(dir);
    }
    let writing = action == "append";
    if writing && !dir.join("state.json").try_exists()? {
        return Ok(History::default());
    }
    if !writing {
        fs::create_dir_all(dir)?;
    }
    let lock_path = dir.join("writer.lock");
    crate::cleanup::regular(dir, "writer.lock")?;
    let lock = fs::OpenOptions::new()
        .create(!writing)
        .truncate(false)
        .write(true)
        .open(lock_path)?;
    let start = Instant::now();
    while !fs4::fs_std::FileExt::try_lock_exclusive(&lock)? {
        ensure!(start.elapsed() < Duration::from_secs(1), "Activity busy");
        std::thread::sleep(Duration::from_millis(3));
    }
    let mut history = load(dir)?;
    if writing {
        if !history.enabled {
            return Ok(history);
        }
        batch.retain(|e| e.time > history.since);
        if batch.is_empty() {
            return Ok(history);
        }
        history.events.append(&mut batch);
        history.events.sort_by_key(|e| e.time);
        history
            .events
            .drain(..history.events.len().saturating_sub(200));
    } else {
        match action {
            "enable" => history.enabled = true,
            "disable" => history.enabled = false,
            "clear" => history.events.clear(),
            _ => anyhow::bail!("Unknown action"),
        }
        history.since = now();
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let data = serde_json::to_vec(&history)?;
    ensure!(data.len() <= 4 * 1024 * 1024, "History too large");
    std::io::Write::write_all(&mut tmp, &data)?;
    // Close the temporary handle before publication on Windows.
    let mut temp = tmp.into_temp_path();
    let start = Instant::now();
    loop {
        match temp.persist(dir.join("state.json")) {
            Ok(()) => break,
            Err(e)
                if e.error.kind() == std::io::ErrorKind::PermissionDenied
                    && start.elapsed() < Duration::from_millis(150) =>
            {
                temp = e.path;
                std::thread::sleep(Duration::from_millis(4));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(history)
}

pub fn manage(action: &str) -> Result<serde_json::Value> {
    ensure!(
        matches!(action, "read" | "enable" | "disable" | "clear"),
        "Unknown action"
    );
    let mut history = change(&folder()?, action, vec![])?;
    for e in &mut history.events {
        e.time /= 1_000_000;
    }
    Ok(serde_json::json!({"enabled":history.enabled,"events":history.events}))
}

enum Message {
    Entry(Event),
    Flush(SyncSender<()>),
}
static QUEUE: OnceLock<Option<SyncSender<Message>>> = OnceLock::new();

fn writer() -> Option<SyncSender<Message>> {
    let (tx, rx) = mpsc::sync_channel(256);
    std::thread::Builder::new()
        .name("local-activity".into())
        .spawn(move || {
            let Ok(dir) = folder() else { return };
            while let Ok(first) = rx.recv() {
                let mut entries = vec![];
                let mut ack = None;
                // Coalesce bursts without delaying any MCP response.
                let deadline = Instant::now() + Duration::from_millis(150);
                let pending = std::iter::from_fn(|| {
                    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .ok()
                });
                for message in std::iter::once(first).chain(pending).take(128) {
                    match message {
                        Message::Entry(e) => entries.push(e),
                        Message::Flush(tx) => {
                            ack = Some(tx);
                            break;
                        }
                    }
                }
                if !entries.is_empty() && dir.join("state.json").is_file() {
                    let _ = change(&dir, "append", entries);
                }
                if let Some(tx) = ack {
                    let _ = tx.try_send(());
                }
            }
        })
        .ok()?;
    Some(tx)
}

pub fn record(
    operation: &'static str,
    client: Option<&str>,
    project: Option<&Path>,
    start: Instant,
    error: Option<&'static str>,
) {
    let time = now();
    let duration_us = start.elapsed().as_micros() as u64;
    // Untrusted client names can contain paths, tokens or arbitrary payloads.
    let client = client.filter(|name| {
        matches!(
            *name,
            "codex-mcp-client"
                | "codex"
                | "CodeAtlas"
                | "claude-code"
                | "Claude Desktop"
                | "claude-ai"
                | "cursor"
                | "Cursor"
                | "windsurf"
                | "Windsurf"
                | "opencode"
                | "Visual Studio Code"
                | "vscode"
                | "Antigravity"
                | "gemini-cli"
        )
    });
    if let Some(tx) = QUEUE.get_or_init(writer) {
        let _ = tx.try_send(Message::Entry(Event {
            operation: operation.into(),
            time,
            client: client.map(str::to_owned),
            project: project.map(Path::to_owned),
            duration_us,
            error: error.map(str::to_owned),
        }));
    }
}

// Only on CLI exit. A stopped or inaccessible writer cannot hold the server open.
pub fn flush() {
    if let Some(Some(tx)) = QUEUE.get() {
        let (ack, rx) = mpsc::sync_channel(1);
        if tx.try_send(Message::Flush(ack)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_millis(250));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(time: u64) -> Event {
        Event {
            time,
            operation: "atlas_context".into(),
            client: None,
            project: None,
            duration_us: 3,
            error: None,
        }
    }

    #[test]
    fn consent_and_clear_reject_pending_events() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = &crate::project_root(tmp.path())?.join("activity");
        assert!(!change(dir, "read", vec![])?.enabled);
        change(dir, "append", vec![event(now())])?;
        assert!(!dir.exists());
        let enabled = change(dir, "enable", vec![])?;
        change(dir, "append", vec![event(enabled.since + 1)])?;
        assert_eq!(load(dir)?.events.len(), 1);
        change(dir, "disable", vec![])?;
        let path = dir.join("state.json");
        let before = fs::read(&path)?;
        change(dir, "append", vec![event(now())])?;
        assert_eq!(before, fs::read(&path)?);
        let pending = event(now());
        change(dir, "enable", vec![])?;
        change(dir, "append", vec![pending])?;
        assert_eq!(load(dir)?.events.len(), 1);
        let pending = event(now());
        change(dir, "clear", vec![])?;
        change(dir, "append", vec![pending])?;
        assert!(load(dir)?.events.is_empty());
        Ok(())
    }

    #[test]
    fn refuses_repository_and_linked_storage() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = crate::project_root(tmp.path())?.join("activity");
        fs::write(tmp.path().join(".git"), "gitdir: elsewhere")?;
        assert!(change(&dir, "enable", vec![]).is_err());
        assert!(!dir.exists());
        #[cfg(unix)]
        {
            fs::remove_file(tmp.path().join(".git"))?;
            std::os::unix::fs::symlink(tmp.path(), &dir)?;
            assert!(change(&dir, "enable", vec![]).is_err());
        }
        Ok(())
    }
}
