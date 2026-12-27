#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cleanup;
use atlas_core::setup::mcp_check;

use atlas_core::setup::{update_registered_projects, RegisteredProject as ProjectEntry};
use atlas_core::{Config, GraphOptions, IndexJob, Progress};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{json, to_value, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, PhysicalPosition, PhysicalSize, Position, Size, State, WebviewWindow,
    Window, WindowEvent,
};

type AppResult<T> = Result<T, String>;

const MAX_RECENT_PROJECTS: usize = 50;

#[derive(Clone, Serialize)]
struct ProjectSummary {
    key: String,
    watching: bool,
    watch_error: Option<String>,
    available: bool,
    last: Option<LastIndex>,
    database_bytes: Option<u64>,
    elapsed_ms: Option<u64>,
    root: String,
    name: String,
    auto_update: bool,
    indexed: bool,
    phase: String,
    current: usize,
    total: usize,
    message: String,
}

struct ActiveSession {
    session: Arc<Session>,
    worker: JoinHandle<()>,
}

impl ActiveSession {
    fn stop(self) {
        self.session.stopped.store(true, Ordering::Release);
        self.session.cancelled.store(true, Ordering::Release);
        let _ = self.session.refresh.try_send(None);
        let _ = self.worker.join();
    }
}

struct Workspace {
    maintenance: std::sync::RwLock<()>,
    selected: Mutex<Option<String>>,
    sessions: Mutex<BTreeMap<String, ActiveSession>>,
    recents: Mutex<Vec<ProjectEntry>>,
    recents_path: PathBuf,
    update_gate: Arc<Mutex<()>>,
}

#[derive(Clone, Serialize)]
struct LastIndex {
    revision: u64,
    indexed_at: u64,
    duration_ms: u64,
    added: usize,
    modified: usize,
    removed: usize,
}

impl From<&atlas_core::Change> for LastIndex {
    fn from(c: &atlas_core::Change) -> Self {
        Self {
            revision: c.revision,
            indexed_at: c.indexed_at,
            duration_ms: c.duration_ms,
            added: c.added,
            modified: c.modified,
            removed: c.removed,
        }
    }
}

type Completion = SyncSender<AppResult<()>>;

struct Session {
    last: Mutex<Option<(Option<std::time::SystemTime>, LastIndex)>>,
    watching: AtomicBool,
    watch_error: Mutex<Option<String>>,
    retry_watch: AtomicBool,
    timing: Mutex<Option<(Instant, Option<Duration>)>>,
    access: std::sync::RwLock<()>,
    root: PathBuf,
    progress: Mutex<Progress>,
    auto: AtomicBool,
    stopped: AtomicBool,
    cancelled: AtomicBool,
    refresh: SyncSender<Option<Completion>>,
    update_gate: Arc<Mutex<()>>,
}

fn norm_project_key(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/").trim_end_matches('/').to_lowercase()
    } else {
        path.to_string()
    }
}

fn same_project_path(left: &str, right: &str) -> bool {
    norm_project_key(left) == norm_project_key(right)
}

fn persist_recents(
    workspace: &Workspace,
    edit: impl FnOnce(&mut Vec<ProjectEntry>) -> anyhow::Result<()>,
) -> AppResult<()> {
    let mut recents = workspace.recents.lock().unwrap();
    *recents = update_registered_projects(&workspace.recents_path, edit)
        .map_err(|e| format!("Could not save the project list: {e:#}"))?;
    Ok(())
}

fn resolve_auto_preference(root: &Path, saved_auto: Option<bool>) -> AppResult<bool> {
    let config_file = atlas_core::index_dir(root).join("config.json");
    if config_file.is_file() {
        let disk_auto = Config::read(root).map_err(error)?.auto_update;
        Ok(match saved_auto {
            Some(false) if !disk_auto => false,
            Some(saved) => saved && disk_auto,
            None => disk_auto,
        })
    } else {
        Ok(saved_auto.unwrap_or(true))
    }
}

impl Workspace {
    fn normal_operation(&self) -> AppResult<std::sync::RwLockReadGuard<'_, ()>> {
        self.maintenance
            .try_read()
            .map_err(|_| "Cleanup is running. Try again when it finishes.".into())
    }
    fn session(&self) -> AppResult<Arc<Session>> {
        let selected_key = self
            .selected
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "Open a project folder first".to_string())?;
        self.sessions
            .lock()
            .unwrap()
            .get(&selected_key)
            .map(|entry| Arc::clone(&entry.session))
            .ok_or_else(|| "Open a project folder first".into())
    }

    fn session_by_key(&self, key: &str) -> Option<Arc<Session>> {
        self.sessions
            .lock()
            .unwrap()
            .get(key)
            .map(|entry| Arc::clone(&entry.session))
    }

    fn ensure_session(
        &self,
        root: PathBuf,
        auto: bool,
        run_initial_index: bool,
        has_existing_index: bool,
    ) -> Arc<Session> {
        let key = norm_project_key(&root.display().to_string());
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(existing) = sessions.get(&key) {
            let session = Arc::clone(&existing.session);
            session.auto.store(auto, Ordering::Release);
            if run_initial_index {
                let _ = session.refresh.try_send(None);
            }
            return session;
        }
        let active = Session::start(
            root,
            auto,
            run_initial_index,
            has_existing_index,
            Arc::clone(&self.update_gate),
        );
        let session = Arc::clone(&active.session);
        sessions.insert(key, active);
        session
    }

    fn stop_key(&self, key: &str) -> bool {
        let removed = self.sessions.lock().unwrap().remove(key);
        if let Some(active) = removed {
            active.stop();
            true
        } else {
            false
        }
    }

    fn stop_all(&self) {
        *self.selected.lock().unwrap() = None;
        let drained = std::mem::take(&mut *self.sessions.lock().unwrap());
        for active in drained.into_values() {
            active.stop();
        }
    }

    fn prune_evicted_sessions(&self, keep_keys: &[String]) {
        let evicted: Vec<ActiveSession> = {
            let mut sessions = self.sessions.lock().unwrap();
            let remove_keys: Vec<String> = sessions
                .keys()
                .filter(|k| !keep_keys.iter().any(|keep| keep == *k))
                .cloned()
                .collect();
            remove_keys
                .into_iter()
                .filter_map(|k| sessions.remove(&k))
                .collect()
        };
        for active in evicted {
            active.stop();
        }
    }

    fn start_background_recents(&self) {
        let entries = self.recents.lock().unwrap().clone();
        for entry in entries {
            let candidate = Path::new(&entry.root);
            if !candidate.is_dir() {
                continue;
            }
            let Ok(valid_root) = atlas_core::project_root(candidate) else {
                continue;
            };
            if !same_project_path(&entry.root, &valid_root.display().to_string()) {
                continue;
            }
            let has_existing_index = atlas_core::has_index(&valid_root);
            let preference = resolve_auto_preference(&valid_root, Some(entry.auto_update));
            // Never silently create `.codeatlas` on cold startup in an unindexed directory;
            // automatically watch and refresh all repositories that have an index and auto_update on.
            let active_auto = matches!(preference, Ok(true)) && has_existing_index;
            let session =
                self.ensure_session(valid_root, active_auto, active_auto, has_existing_index);
            if let Err(reason) = preference {
                *session.watch_error.lock().unwrap() = Some(reason);
            }
        }
    }
}

impl Session {
    fn start(
        root: PathBuf,
        auto: bool,
        run_initial_index: bool,
        has_existing_index: bool,
        update_gate: Arc<Mutex<()>>,
    ) -> ActiveSession {
        let (refresh, requested) = mpsc::sync_channel(1);
        let initial_progress = if run_initial_index {
            Progress {
                phase: "scanning".into(),
                message: "Checking project files".into(),
                ..Progress::default()
            }
        } else if has_existing_index {
            Progress {
                phase: "ready".into(),
                message: if auto {
                    "Watching for changes".into()
                } else {
                    "Auto-update off · index ready".into()
                },
                ..Progress::default()
            }
        } else {
            Progress {
                phase: "idle".into(),
                message: "Auto-update off · click Index to build .codeatlas".into(),
                ..Progress::default()
            }
        };
        let session = Arc::new(Self {
            last: Mutex::new(None),
            watching: AtomicBool::new(false),
            watch_error: Mutex::new(None),
            retry_watch: AtomicBool::new(false),
            timing: Mutex::new(None),
            access: Default::default(),
            root,
            progress: Mutex::new(initial_progress),
            auto: AtomicBool::new(auto),
            stopped: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            refresh,
            update_gate,
        });
        let worker_session = Arc::clone(&session);
        let worker = std::thread::spawn(move || worker_session.run(requested, run_initial_index));
        ActiveSession { session, worker }
    }

    fn last_index(&self) -> Option<LastIndex> {
        let _access = self.access.read().unwrap_or_else(|e| e.into_inner());
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        // A CLI update can publish a revision even while Desktop watching is paused.
        let stamp = fs::metadata(atlas_core::index_dir(&self.root).join("manifest.json"))
            .and_then(|m| m.modified())
            .ok();
        let mut cache = self.last.lock().unwrap();
        if let Some((previous, last)) = &*cache {
            if stamp == *previous {
                return Some(last.clone());
            }
        }
        let last = LastIndex::from(atlas_core::changes(&self.root, 1).ok()?.first()?);
        *cache = Some((stamp, last.clone()));
        Some(last)
    }

    fn run(&self, requested: Receiver<Option<Completion>>, mut manual: bool) {
        let mut reply: Option<Completion> = None;
        let dirty = Arc::new(AtomicBool::new(false));
        let mut watcher: Option<RecommendedWatcher> = None;
        let mut watch_error: Option<String> = None;
        let mut dirty_since = None;
        let mut fallback_checked = Instant::now();

        while !self.stopped.load(Ordering::Acquire) {
            let auto_enabled = self.auto.load(Ordering::Acquire);
            if self.retry_watch.swap(false, Ordering::AcqRel) {
                watch_error = None;
                *self.watch_error.lock().unwrap() = None;
            }
            if auto_enabled && watcher.is_none() && watch_error.is_none() {
                match self.watch(Arc::clone(&dirty)) {
                    Ok(w) => watcher = Some(w),
                    Err(err) => watch_error = Some(err.to_string()),
                }
                *self.watch_error.lock().unwrap() = watch_error.clone();
                self.watching.store(watcher.is_some(), Ordering::Release);
            } else if !auto_enabled && (watcher.is_some() || watch_error.is_some()) {
                watcher = None;
                self.watching.store(false, Ordering::Release);
                *self.watch_error.lock().unwrap() = None;
                watch_error = None;
                dirty.store(false, Ordering::Release);
                dirty_since = None;
            }

            if dirty.swap(false, Ordering::AcqRel) && auto_enabled {
                dirty_since = Some(Instant::now());
            }
            let automatic = auto_enabled
                && (dirty_since.is_some_and(|since| since.elapsed() >= Duration::from_millis(500))
                    || (watch_error.is_some()
                        && fallback_checked.elapsed() >= Duration::from_secs(15)));

            if manual || automatic {
                let started = Instant::now();
                *self.timing.lock().unwrap() = Some((started, None));
                dirty_since = None;
                self.cancelled.store(false, Ordering::Release);
                if self.stopped.load(Ordering::Acquire) {
                    break;
                }
                {
                    let mut p = self.progress.lock().unwrap();
                    if !matches!(p.phase.as_str(), "indexing" | "embedding") {
                        p.phase = "scanning".into();
                        p.message = "Checking project files".into();
                        p.current = 0;
                        p.total = 0;
                    }
                }
                let gate_guard = self
                    .update_gate
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if self.stopped.load(Ordering::Acquire) {
                    drop(gate_guard);
                    break;
                }
                if !manual && !self.auto.load(Ordering::Acquire) {
                    let mut p = self.progress.lock().unwrap();
                    p.phase = "ready".into();
                    p.message = "Auto-update off · index ready".into();
                    continue;
                }
                let result = if self.cancelled.load(Ordering::Acquire) {
                    Err(anyhow::anyhow!("Indexing cancelled"))
                } else if !valid_target(&self.root) {
                    Err(anyhow::anyhow!("Project path unavailable or changed"))
                } else {
                    atlas_core::update(
                        &self.root,
                        IndexJob {
                            cancelled: &self.cancelled,
                            rebuild: false,
                            progress: &|progress| {
                                *self.progress.lock().unwrap() = progress;
                            },
                        },
                    )
                };
                if let Ok(change) = &result {
                    let _access = self.access.write().unwrap_or_else(|e| e.into_inner());
                    let mut cache = self.last.lock().unwrap();
                    if cache
                        .as_ref()
                        .is_some_and(|(_, last)| last.revision != change.revision)
                    {
                        *cache = None;
                    }
                    drop(cache);
                    let desired_auto = self.auto.load(Ordering::Acquire);
                    if let Ok(mut cfg) = Config::read(&self.root) {
                        if cfg.auto_update != desired_auto {
                            cfg.auto_update = desired_auto;
                            let _ = cfg.write(&self.root);
                        }
                    }
                }
                drop(gate_guard);
                *self.timing.lock().unwrap() = Some((started, Some(started.elapsed())));
                if let Err(error) = &result {
                    let mut progress = self.progress.lock().unwrap();
                    if self.cancelled.load(Ordering::Acquire) {
                        progress.phase = "cancelled".into();
                        progress.message = "Indexing cancelled".into();
                    } else {
                        progress.phase = "error".into();
                        progress.message = format!("{error:#}");
                    }
                } else if watch_error.is_some() && auto_enabled {
                    self.progress.lock().unwrap().message =
                        "Index ready · checking periodically".into();
                } else if !self.auto.load(Ordering::Acquire) {
                    let mut progress = self.progress.lock().unwrap();
                    if progress.phase == "ready" {
                        progress.message = "Auto-update off · index ready".into();
                    }
                }
                if let Some(tx) = reply.take() {
                    let _ = tx.send(result.map(|_| ()).map_err(|e| format!("{e:#}")));
                }
                fallback_checked = Instant::now();
            }
            let wait_ms = if dirty_since.is_some() {
                200
            } else if auto_enabled {
                350
            } else {
                800
            };
            manual = match requested.recv_timeout(Duration::from_millis(wait_ms)) {
                Ok(completion) => {
                    reply = completion;
                    true
                }
                Err(_) => false,
            };
        }
        drop(watcher);
    }

    fn watch(&self, dirty: Arc<AtomicBool>) -> notify::Result<RecommendedWatcher> {
        let root = self.root.clone();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let relevant = match event {
                Ok(event) => {
                    !matches!(event.kind, EventKind::Access(_))
                        && event
                            .paths
                            .iter()
                            .any(|path| atlas_core::watch_relevant(&root, path))
                }
                Err(_) => true,
            };
            if relevant {
                dirty.store(true, Ordering::Release);
            }
        })?;
        watcher.watch(&self.root, RecursiveMode::Recursive)?;
        Ok(watcher)
    }
}

#[derive(Serialize)]
struct ProjectStatus {
    #[serde(flatten)]
    progress: Progress,
    auto_update: bool,
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn valid_target(path: &Path) -> bool {
    atlas_core::project_root(path).is_ok_and(|root| {
        same_project_path(&root.display().to_string(), &path.display().to_string())
    })
}

#[tauri::command]
async fn recent_projects(workspace: State<'_, Workspace>) -> AppResult<Vec<ProjectSummary>> {
    let entries = workspace.recents.lock().unwrap().clone();
    let targets: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let key = norm_project_key(&entry.root);
            let session = workspace.session_by_key(&key);
            (entry, key, session)
        })
        .collect();
    tauri::async_runtime::spawn_blocking(move || {
        targets
            .into_iter()
            .map(|(entry, key, session)| {
                let root = Path::new(&entry.root);
                let available = valid_target(root);
                let database_bytes = available
                    .then(|| {
                        fs::metadata(atlas_core::index_dir(root).join("index.db"))
                            .ok()
                            .filter(|m| m.is_file())
                            .map(|m| m.len())
                    })
                    .flatten();
                let indexed = database_bytes.is_some();
                let mut summary = ProjectSummary {
                    key,
                    available,
                    indexed,
                    database_bytes,
                    last: None,
                    elapsed_ms: None,
                    watching: false,
                    watch_error: None,
                    auto_update: entry.auto_update,
                    name: entry.name,
                    root: entry.root,
                    current: 0,
                    total: 0,
                    phase: "idle".into(),
                    message: "Not indexed yet".into(),
                };
                if !available {
                    summary.phase = "error".into();
                    summary.message = "Project path unavailable or changed".into();
                } else if let Some(s) = session {
                    let p = s.progress.lock().unwrap().clone();
                    summary.phase = p.phase;
                    summary.message = p.message;
                    summary.current = p.current;
                    summary.total = p.total;
                    summary.elapsed_ms = s.timing.lock().unwrap().map(|(start, done)| {
                        done.unwrap_or_else(|| start.elapsed()).as_millis() as u64
                    });
                    if indexed {
                        summary.last = s.last_index();
                    }
                    summary.watch_error = s.watch_error.lock().unwrap().clone();
                    summary.watching =
                        s.watching.load(Ordering::Acquire) && s.auto.load(Ordering::Acquire);
                } else if indexed {
                    summary.phase = "ready".into();
                    summary.message = "Index ready".into();
                }
                summary
            })
            .collect()
    })
    .await
    .map_err(error)
}

fn register_project_entry(workspace: &Workspace, raw_root: &str) -> AppResult<(String, String)> {
    let _guard = workspace.normal_operation()?;
    let root = atlas_core::project_root(Path::new(raw_root)).map_err(error)?;
    let root_str = root.display().to_string();
    let key = norm_project_key(&root_str);
    let config_file = atlas_core::index_dir(&root).join("config.json");
    let has_config = config_file.is_file();
    let has_existing_index = atlas_core::has_index(&root);

    let saved_auto = workspace
        .recents
        .lock()
        .unwrap()
        .iter()
        .find(|entry| same_project_path(&entry.root, &root_str))
        .map(|entry| entry.auto_update);

    let auto = resolve_auto_preference(&root, saved_auto)?;

    let project = ProjectEntry {
        root: root_str,
        name: atlas_core::project_name(&root),
        auto_update: auto,
    };
    persist_recents(workspace, |recents| {
        recents.retain(|entry| !same_project_path(&entry.root, &project.root));
        anyhow::ensure!(
            recents.len() < MAX_RECENT_PROJECTS,
            "Project limit reached ({MAX_RECENT_PROJECTS})"
        );
        recents.insert(0, project.clone());
        Ok(())
    })?;

    if has_config {
        if let Ok(mut cfg) = Config::read(&root) {
            if cfg.auto_update != auto {
                cfg.auto_update = auto;
                let _ = cfg.write(&root);
            }
        }
    }

    let keep_keys: Vec<String> = workspace
        .recents
        .lock()
        .unwrap()
        .iter()
        .map(|entry| norm_project_key(&entry.root))
        .collect();
    workspace.prune_evicted_sessions(&keep_keys);

    let already_watching = workspace
        .session_by_key(&key)
        .is_some_and(|s| s.auto.load(Ordering::Acquire) && has_existing_index);
    // A cleared project keeps its writer lock and preference. Wait for explicit indexing.
    let paused = !has_existing_index && atlas_core::index_dir(&root).join("writer.lock").exists();
    workspace.ensure_session(
        root,
        auto && !paused,
        auto && !already_watching && !paused,
        has_existing_index,
    );
    Ok((project.root, key))
}

#[tauri::command]
fn open_project(workspace: State<'_, Workspace>, root: String) -> AppResult<String> {
    if !valid_target(Path::new(&root)) {
        return Err("Project path unavailable or changed".into());
    }
    let (project_root, key) = register_project_entry(&workspace, &root)?;
    *workspace.selected.lock().unwrap() = Some(key);
    Ok(project_root)
}

#[tauri::command]
fn watch_projects(workspace: State<'_, Workspace>, roots: Vec<String>) -> Value {
    let mut skipped = Vec::new();
    for raw in roots {
        if let Err(reason) = register_project_entry(&workspace, &raw) {
            skipped.push(json!({"root":raw, "reason":reason}));
        }
    }
    json!({"limit":MAX_RECENT_PROJECTS, "skipped":skipped})
}

#[tauri::command]
fn close_project(workspace: State<'_, Workspace>) {
    // Return UI to the multi-repository dashboard while keeping background watchers alive.
    *workspace.selected.lock().unwrap() = None;
}

#[tauri::command]
fn remove_project(
    workspace: State<'_, Workspace>,
    root: String,
    delete_index: Option<bool>,
    request: tauri::ipc::Request<'_>,
) -> AppResult<Value> {
    // Tauri maps delete_index to deleteIndex. Reject the raw spelling as well.
    let legacy_delete = matches!(
        request.body(),
        tauri::ipc::InvokeBody::Json(body) if body["delete_index"] == true
    );
    let delete_requested = legacy_delete || delete_index == Some(true);
    remove_from_list(&workspace, &root, delete_requested)
}

fn remove_from_list(workspace: &Workspace, root: &str, delete_index: bool) -> AppResult<Value> {
    let _guard = workspace.normal_operation()?;
    if delete_index {
        return Err("Deleting project data is disabled. Use Remove from list instead.".into());
    }

    // Use the stored path even if the directory disappeared or now points elsewhere.
    let key = norm_project_key(root);
    persist_recents(workspace, |recents| {
        recents.retain(|entry| norm_project_key(&entry.root) != key);
        Ok(())
    })?;
    let was_selected = workspace
        .selected
        .lock()
        .unwrap()
        .take_if(|selected| selected == &key)
        .is_some();
    workspace.stop_key(&key);
    Ok(json!({
        "removed": true,
        "closed_active": was_selected,
        "deleted_index": false,
    }))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedWindowState {
    #[serde(default)]
    skip_tray_hint: bool,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    #[serde(default)]
    has_position: bool,
    #[serde(default)]
    maximized: bool,
}

impl Default for SavedWindowState {
    fn default() -> Self {
        Self {
            skip_tray_hint: false,
            width: 1320,
            height: 850,
            x: 0,
            y: 0,
            has_position: false,
            maximized: false,
        }
    }
}

struct WindowTracker {
    tray_language: Mutex<Option<bool>>,
    path: PathBuf,
    state: Mutex<SavedWindowState>,
}

impl WindowTracker {
    fn load(path: PathBuf) -> Self {
        let state = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SavedWindowState>(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            state: Mutex::new(state),
            tray_language: Mutex::new(None),
        }
    }

    fn update_metrics(
        &self,
        is_min: bool,
        is_max: bool,
        pos: Option<PhysicalPosition<i32>>,
        size: Option<PhysicalSize<u32>>,
    ) {
        if is_min {
            return;
        }
        let mut s = self.state.lock().unwrap();
        s.maximized = is_max;
        if !is_max {
            if let Some(sz) = size {
                if sz.width >= 600 && sz.height >= 450 {
                    s.width = sz.width;
                    s.height = sz.height;
                }
            }
            if let Some(p) = pos {
                if p.x > -25_000 && p.y > -25_000 {
                    s.x = p.x;
                    s.y = p.y;
                    s.has_position = true;
                }
            }
        }
    }

    fn capture_webview(&self, win: &WebviewWindow) {
        self.update_metrics(
            win.is_minimized().unwrap_or(false),
            win.is_maximized().unwrap_or(false),
            win.outer_position().ok(),
            win.inner_size().ok(),
        );
    }

    fn capture_window(&self, win: &Window) {
        self.update_metrics(
            win.is_minimized().unwrap_or(false),
            win.is_maximized().unwrap_or(false),
            win.outer_position().ok(),
            win.inner_size().ok(),
        );
    }

    fn flush(&self) {
        if let Some(parent) = self.path.parent() {
            if fs::create_dir_all(parent).is_ok() {
                let snapshot = self.state.lock().unwrap().clone();
                if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
                    let _ = fs::write(&self.path, bytes);
                }
            }
        }
    }

    fn restore(&self, win: &WebviewWindow) {
        let s = self.state.lock().unwrap().clone();
        let monitors = win.available_monitors().unwrap_or_default();
        let target = monitors.into_iter().find(|m| {
            let area = m.work_area();
            s.has_position && native::on_screen(&s, area.position, area.size)
        });
        let saved_monitor = target.is_some();
        if let Some(monitor) = target.or_else(|| win.primary_monitor().ok().flatten()) {
            let area = monitor.work_area();
            let (size, position) = native::placement(&s, saved_monitor, area.position, area.size);
            let _ = win.set_size(Size::Physical(size));
            let _ = win.set_position(Position::Physical(position));
        } else {
            let _ = win.center();
        }
        if s.maximized {
            let _ = win.maximize();
        }
    }
}

#[tauri::command]
fn quit_app(
    app: AppHandle,
    workspace: State<'_, Workspace>,
    win_tracker: State<'_, WindowTracker>,
) {
    if let Some(window) = app.get_webview_window("main") {
        win_tracker.capture_webview(&window);
    }
    win_tracker.flush();
    workspace.stop_all();
    app.exit(0);
}

#[tauri::command]
fn symbol_vector_mode(
    workspace: State<'_, Workspace>,
    project: String,
    enabled: Option<bool>,
) -> AppResult<Value> {
    let _guard = workspace.normal_operation()?;
    let session = workspace.session()?;
    check_query_root(&session.root, &project).map_err(error)?;
    let _gate = if enabled.is_some() {
        Some(
            session
                .update_gate
                .try_lock()
                .map_err(|_| "Indexing in progress. Retry when idle.")?,
        )
    } else {
        None
    };
    let _access = session.access.write().unwrap_or_else(|e| e.into_inner());
    let mut config = Config::read(&session.root).map_err(error)?;
    if let Some(value) = enabled {
        if !atlas_core::has_index(&session.root) || !config.semantic_search {
            return Err("Requires an index and semantic search.".into());
        }
        if config.stable_symbol_vectors != value {
            config.stable_symbol_vectors = value;
            config.write(&session.root).map_err(error)?;
            if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) =
                session.refresh.try_send(None)
            {
                return Err("Setting saved. Reopen the project and run Update.".into());
            }
        }
    }
    Ok(serde_json::json!({"stable":config.stable_symbol_vectors,"semantic":config.semantic_search}))
}

#[tauri::command]
fn project_status(workspace: State<'_, Workspace>) -> ProjectStatus {
    if let Ok(session) = workspace.session() {
        ProjectStatus {
            progress: session.progress.lock().unwrap().clone(),
            auto_update: session.auto.load(Ordering::Acquire),
        }
    } else {
        ProjectStatus {
            progress: Progress {
                phase: "idle".into(),
                ..Progress::default()
            },
            auto_update: true,
        }
    }
}

fn resolve_target_session(workspace: &Workspace, root: Option<String>) -> AppResult<Arc<Session>> {
    let Some(target) = root else {
        let session = workspace.session()?;
        return valid_target(&session.root)
            .then_some(session)
            .ok_or_else(|| "Project path unavailable or changed".into());
    };
    let entry = workspace
        .recents
        .lock()
        .unwrap()
        .iter()
        .find(|entry| entry.root == target)
        .cloned()
        .ok_or("Project is no longer in the list")?;
    let path = PathBuf::from(&entry.root);
    if !valid_target(&path) {
        return Err("Project path unavailable or changed".into());
    }
    if let Some(session) = workspace.session_by_key(&norm_project_key(&target)) {
        return Ok(session);
    }
    let indexed = atlas_core::has_index(&path);
    Ok(workspace.ensure_session(path, false, false, indexed))
}

// A batch waits for this specific request, not just the next "ready" snapshot.
async fn request_index(session: Arc<Session>, wait: bool) -> AppResult<()> {
    let (tx, rx) = mpsc::sync_channel(1);
    match session.refresh.try_send(wait.then_some(tx)) {
        Ok(()) => {}
        Err(mpsc::TrySendError::Full(_)) if !wait => return Ok(()),
        Err(mpsc::TrySendError::Full(_)) => return Err("Update already queued".into()),
        Err(mpsc::TrySendError::Disconnected(_)) => {
            return Err("Project session has closed.".into())
        }
    }
    if wait {
        tauri::async_runtime::spawn_blocking(move || {
            rx.recv()
                .map_err(|_| "Project session has closed.".to_string())?
        })
        .await
        .map_err(error)??;
    }
    Ok(())
}

#[tauri::command]
async fn start_index(
    workspace: State<'_, Workspace>,
    root: Option<String>,
    wait: Option<bool>,
) -> AppResult<()> {
    let session = {
        let _guard = workspace.normal_operation()?;
        resolve_target_session(&workspace, root)?
    };
    request_index(session, wait.unwrap_or(false)).await
}

#[tauri::command]
fn cancel_index(workspace: State<'_, Workspace>, root: Option<String>) -> AppResult<()> {
    let _guard = workspace.normal_operation()?;
    let session = resolve_target_session(&workspace, root)?;
    session.cancelled.store(true, Ordering::Release);
    Ok(())
}

impl Session {
    // Roll the project setting back if the shared registry cannot be saved.
    fn save_watch_config(
        &self,
        enabled: bool,
        persist: impl FnOnce() -> AppResult<()>,
    ) -> AppResult<()> {
        if !atlas_core::index_dir(&self.root).is_dir() {
            return persist();
        }
        let mut cfg = Config::read(&self.root).map_err(error)?;
        let previous = cfg.auto_update;
        if previous == enabled {
            return persist();
        }
        cfg.auto_update = enabled;
        cfg.write(&self.root).map_err(error)?;
        if let Err(reason) = persist() {
            cfg.auto_update = previous;
            cfg.write(&self.root)
                .map_err(|e| format!("{reason}. Rollback failed: {e}"))?;
            return Err(reason);
        }
        Ok(())
    }

    fn watch_result(&self) -> AppResult<()> {
        if self.watching.load(Ordering::Acquire) {
            return Ok(());
        }
        let reason = self.watch_error.lock().unwrap().clone();
        Err(reason.unwrap_or_else(|| "Watcher unavailable".into()))
    }

    fn pause_watch(&self) {
        let mut progress = self.progress.lock().unwrap();
        if progress.phase == "idle" {
            progress.message = "Auto-update off · click Index to build .codeatlas".into();
        } else if progress.phase == "ready" {
            progress.message = "Auto-update off · index ready".into();
        }
    }
}

#[tauri::command]
async fn set_auto_update(
    workspace: State<'_, Workspace>,
    enabled: bool,
    root: Option<String>,
    wait: Option<bool>,
) -> AppResult<()> {
    let session = {
        let _guard = workspace.normal_operation()?;
        let session = resolve_target_session(&workspace, root)?;
        let root_str = session.root.display().to_string();
        let _access = session.access.write().unwrap_or_else(|e| e.into_inner());
        session.save_watch_config(enabled, || {
            persist_recents(&workspace, |recents| {
                let entry = recents
                    .iter_mut()
                    .find(|entry| same_project_path(&entry.root, &root_str))
                    .ok_or_else(|| anyhow::anyhow!("Project is no longer in the list"))?;
                entry.auto_update = enabled;
                Ok(())
            })
        })?;
        session.auto.store(enabled, Ordering::Release);
        session.retry_watch.store(true, Ordering::Release);
        drop(_access);
        session
    };
    if !enabled {
        session.pause_watch();
        return Ok(());
    }
    let wait = wait.unwrap_or(false);
    request_index(session.clone(), wait).await?;
    if wait {
        session.watch_result()?;
    }
    Ok(())
}

#[tauri::command]
fn mcp_config_snippet() -> AppResult<Value> {
    let cli_path = atlas_core::setup::resolve_cli_binary();
    let cli_str = cli_path.display().to_string();
    let json_snippet = atlas_core::setup::render_client_snippet(
        atlas_core::setup::AgentClient::Antigravity,
        &cli_path,
    );
    let toml_snippet =
        atlas_core::setup::render_client_snippet(atlas_core::setup::AgentClient::Codex, &cli_path);
    let opencode_snippet = atlas_core::setup::render_client_snippet(
        atlas_core::setup::AgentClient::OpenCode,
        &cli_path,
    );

    Ok(json!({
        "binary": cli_str,
        "json": json_snippet,
        "toml": toml_snippet,
        "opencode": opencode_snippet,
    }))
}

// Filesystem and PATH operations must not block the WebView's close/retry controls.
async fn setup_task<T: Serialize>(
    action: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> AppResult<Value> {
    tauri::async_runtime::spawn_blocking(move || {
        let result = action().map_err(|err| format!("{err:#}"))?;
        to_value(result).map_err(error)
    })
    .await
    .map_err(error)?
}

#[tauri::command]
async fn local_activity(action: String) -> AppResult<Value> {
    setup_task(move || atlas_core::activity::manage(&action)).await
}

#[tauri::command]
async fn agent_setup_status(client: Option<String>) -> AppResult<Value> {
    if let Some(id) = client {
        return setup_task(move || {
            let binary = atlas_core::setup::resolve_cli_binary();
            atlas_core::setup::inspect_client_config(&id, &binary)
        })
        .await;
    }
    setup_task(atlas_core::setup::setup_overview).await
}

#[tauri::command]
async fn check_mcp_server(
    workspace: State<'_, Workspace>,
    client: String,
    revision: String,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        mcp_check::check(root, &client, &revision)
    })
    .await
}

#[tauri::command]
async fn integration_change(
    workspace: State<'_, Workspace>,
    kind: String,
    target: String,
    project: Option<PathBuf>,
    remove: bool,
    apply: Option<String>,
) -> AppResult<Value> {
    let local = kind == "project";
    let action = move |root: Option<&Path>| {
        let binary = atlas_core::setup::resolve_cli_binary();
        atlas_core::setup::changes::preview(&kind, &target, root, &binary, remove, apply.as_deref())
    };
    if local {
        with_project(workspace, move |root| {
            anyhow::ensure!(
                project.as_deref() == Some(root),
                "Project changed. Preview again."
            );
            action(Some(root))
        })
        .await
    } else {
        setup_task(move || action(None)).await
    }
}

async fn with_project<T, F>(workspace: State<'_, Workspace>, action: F) -> AppResult<Value>
where
    T: Serialize,
    F: FnOnce(&Path) -> anyhow::Result<T> + Send + 'static,
{
    let session = workspace.session()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _access = session.access.read().unwrap_or_else(|e| e.into_inner());
        if session.stopped.load(Ordering::Acquire) {
            return Err("Project session has closed.".into());
        }
        let data = action(&session.root).map_err(error)?;
        to_value(data).map_err(error)
    })
    .await
    .map_err(error)?
}

#[tauri::command]
async fn project_memory(
    workspace: State<'_, Workspace>,
    project: PathBuf,
    edit: Option<(String, atlas_core::memory::backup::editor::Change)>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        anyhow::ensure!(project == root, "Project changed. Reopen memory.");
        atlas_core::memory::backup::editor::open(root, edit)
    })
    .await
}

#[tauri::command]
async fn export_memory(workspace: State<'_, Workspace>, folder: PathBuf) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::memory::backup::export(root, &folder)
    })
    .await
}

#[tauri::command]
async fn preview_memory(workspace: State<'_, Workspace>, file: PathBuf) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::memory::backup::preview(root, &file)
    })
    .await
}

#[tauri::command]
async fn restore_memory(
    workspace: State<'_, Workspace>,
    file: PathBuf,
    folder: PathBuf,
    choices: atlas_core::memory::backup::Choices,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::memory::backup::restore(root, &file, &folder, choices)
    })
    .await
}

#[tauri::command]
async fn memory_mode(
    workspace: State<'_, Workspace>,
    project: PathBuf,
    target: Option<String>,
    files: Vec<String>,
    apply: Option<String>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        anyhow::ensure!(project == root, "Project changed. Preview again.");
        atlas_core::memory::mode::configure(root, target.as_deref(), &files, apply.as_deref())
    })
    .await
}

#[tauri::command]
async fn memory_status(workspace: State<'_, Workspace>) -> AppResult<Value> {
    with_project(workspace, |root| Ok(atlas_core::git::memory_status(root))).await
}

#[tauri::command]
async fn project_ignore(
    workspace: State<'_, Workspace>,
    apply: Option<String>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::git::root_ignore(root, apply.as_deref())
    })
    .await
}

#[tauri::command]
fn open_memory_folder(workspace: State<'_, Workspace>) -> AppResult<()> {
    let path = atlas_core::git::memory_folder(&workspace.session()?.root).map_err(error)?;
    #[cfg(windows)]
    let opener = "explorer.exe";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let opener = "xdg-open";
    std::process::Command::new(opener)
        .arg(path)
        .spawn()
        .map_err(error)?;
    Ok(())
}

#[tauri::command]
async fn project_overview(workspace: State<'_, Workspace>) -> AppResult<Value> {
    with_project(workspace, atlas_core::overview).await
}

fn check_query_root(root: &Path, project: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        root == Path::new(project),
        "Project changed. Run the query again."
    );
    Ok(())
}

fn desktop_budget(value: Option<usize>) -> anyhow::Result<usize> {
    let budget = value.unwrap_or(1_200);
    anyhow::ensure!(
        (250..=100_000).contains(&budget) && budget % 50 == 0,
        "Invalid Desktop BPE budget"
    );
    Ok(budget)
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn project_graph(
    workspace: State<'_, Workspace>,
    project: String,
    kind: String,
    center: Option<String>,
    depth: Option<usize>,
    limit: Option<usize>,
    query: Option<String>,
    language: Option<String>,
    confidence: Option<String>,
    group: Option<String>,
) -> AppResult<Value> {
    let options = GraphOptions {
        kind,
        center,
        depth,
        limit,
        query,
        language,
        confidence,
        group,
    };
    with_project(workspace, move |root| {
        check_query_root(root, &project)?;
        atlas_core::graph(root, options)
    })
    .await
}

#[tauri::command]
async fn project_search(
    workspace: State<'_, Workspace>,
    project: String,
    query: String,
    limit: Option<usize>,
    exact: Option<bool>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        check_query_root(root, &project)?;
        if exact.unwrap_or(false) {
            let mut hits =
                atlas_core::search_filtered(root, &query, "symbol", limit.unwrap_or(30))?;
            hits.retain(|hit| hit.node.name.eq_ignore_ascii_case(query.trim()));
            return Ok(hits);
        }
        atlas_core::search(root, &query, limit.unwrap_or(30))
    })
    .await
}

#[tauri::command]
async fn project_source(
    workspace: State<'_, Workspace>,
    project: String,
    path: String,
    start_line: Option<u32>,
    end_line: Option<u32>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        check_query_root(root, &project)?;
        atlas_core::source(root, &path, start_line, end_line)
    })
    .await
}

#[tauri::command]
async fn project_context(
    workspace: State<'_, Workspace>,
    project: String,
    query: String,
    max_tokens: Option<usize>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        check_query_root(root, &project)?;
        atlas_core::context(root, &query, desktop_budget(max_tokens)?)
    })
    .await
}

#[tauri::command]
async fn project_changes(
    workspace: State<'_, Workspace>,
    limit: Option<usize>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::changes(root, limit.unwrap_or(20))
    })
    .await
}

#[tauri::command]
async fn project_metrics(workspace: State<'_, Workspace>) -> AppResult<Value> {
    with_project(workspace, atlas_core::metrics).await
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        if !window.is_visible().unwrap_or(true) {
            app.state::<WindowTracker>().restore(&window);
        }
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let config_dir = app.path().app_config_dir()?;
            let win_tracker = WindowTracker::load(config_dir.join("window-state.json"));
            if let Some(main_win) = app.get_webview_window("main") {
                win_tracker.restore(&main_win);
            }
            app.manage(win_tracker);

            let recents_path = config_dir.join("projects.json");
            let mut recents: Vec<ProjectEntry> = fs::read(&recents_path)
                .ok()
                .and_then(|data| serde_json::from_slice(&data).ok())
                .unwrap_or_default();
            recents.truncate(MAX_RECENT_PROJECTS);
            let workspace = Workspace {
                maintenance: Default::default(),
                selected: Mutex::new(None),
                sessions: Mutex::new(BTreeMap::new()),
                recents: Mutex::new(recents),
                recents_path,
                update_gate: Arc::new(Mutex::new(())),
            };
            workspace.start_background_recents();
            app.manage(workspace);

            let show = MenuItem::with_id(app, "show", "Show CodeAtlas", true, None::<&str>)?;
            let exit = MenuItem::with_id(app, "quit", "Quit CodeAtlas", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &exit])?;
            let mut tray = TrayIconBuilder::with_id("main")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip("CodeAtlas")
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main(app),
                    "quit" => {
                        let tracker = app.state::<WindowTracker>();
                        if let Some(window) = app.get_webview_window("main") {
                            tracker.capture_webview(&window);
                        }
                        tracker.flush();
                        app.state::<Workspace>().stop_all();
                        app.exit(0);
                    }
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                let tracker = window.state::<WindowTracker>();
                match event {
                    WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                        tracker.capture_window(window);
                    }
                    WindowEvent::Focused(false) => {
                        tracker.capture_window(window);
                        tracker.flush();
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        tracker.prepare_tray(window);
                        let _ = window.hide();
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            local_activity,
            recent_projects,
            open_project,
            watch_projects,
            close_project,
            remove_project,
            cleanup::preview_cleanup,
            cleanup::apply_cleanup,
            quit_app,
            project_status,
            start_index,
            cancel_index,
            set_auto_update,
            symbol_vector_mode,
            mcp_config_snippet,
            agent_setup_status,
            check_mcp_server,
            integration_change,
            project_overview,
            memory_status,
            project_memory,
            export_memory,
            preview_memory,
            restore_memory,
            project_ignore,
            memory_mode,
            open_memory_folder,
            project_graph,
            project_graph::graph_path,
            project_graph::open_graph_location,
            project_graph::save_graph_png,
            native::tray_language,
            project_search,
            project_source,
            project_context,
            project_changes,
            project_metrics,
        ])
        .run(tauri::generate_context!())
        .expect("CodeAtlas desktop failed");
}

mod native;
mod project_graph;

#[cfg(test)]
mod dashboard_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_query_scope_and_budget() {
        assert!(check_query_root(Path::new("one"), "one").is_ok());
        assert!(check_query_root(Path::new("one"), "two").is_err());
        assert_eq!(desktop_budget(None).unwrap(), 1200);
        for n in [250, 1200, 100_000] {
            assert_eq!(desktop_budget(Some(n)).unwrap(), n);
        }
        for n in [0, 1, 249, 275, 100_050] {
            assert!(desktop_budget(Some(n)).is_err());
        }
    }

    pub(super) fn test_workspace(base: &Path) -> Workspace {
        let recents_path = base.join("projects.json");
        let entries = if recents_path.exists() {
            serde_json::from_slice(&fs::read(&recents_path).unwrap()).unwrap()
        } else {
            Vec::new()
        };
        Workspace {
            maintenance: Default::default(),
            selected: Mutex::new(None),
            sessions: Mutex::new(BTreeMap::new()),
            recents: Mutex::new(entries),
            recents_path,
            update_gate: Arc::new(Mutex::new(())),
        }
    }

    pub(super) fn add_repo(ws: &Workspace, path: &Path) -> (String, String) {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("lib.rs"), "pub fn example() {}").unwrap();
        let result = register_project_entry(ws, path.to_str().unwrap()).unwrap();
        let session = ws.session_by_key(&result.1).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while session.progress.lock().unwrap().phase != "ready" {
            assert!(Instant::now() < deadline, "Index did not become ready");
            std::thread::sleep(Duration::from_millis(50));
        }
        result
    }

    #[test]
    fn cleanup_stops_only_target_and_retains_card_on_registry_error() {
        let dir = tempfile::tempdir().unwrap();
        let ws = test_workspace(dir.path());
        let (root, key) = add_repo(&ws, &dir.path().join("a"));
        let (_, other) = add_repo(&ws, &dir.path().join("b"));
        let watcher = ws.session_by_key(&other).unwrap();
        *ws.selected.lock().unwrap() = Some(key);
        let request = |token| cleanup::Request {
            project: PathBuf::from(&root),
            token,
            full: false,
            forget: true,
            folder: None,
            confirmation: String::new(),
        };
        assert!(cleanup::apply(&ws, request("old".into())).is_err());
        assert!(ws.session().unwrap().auto.load(Ordering::Acquire));
        let registry_lock = ws.recents_path.with_extension("json.lock");
        fs::remove_file(&registry_lock).unwrap();
        fs::create_dir(&registry_lock).unwrap();
        let token = atlas_core::cleanup::preview(Path::new(&root))
            .unwrap()
            .token;
        let result = cleanup::apply(&ws, request(token)).unwrap();
        assert_eq!(result["removed"], false);
        assert!(result["warning"].is_string());
        assert!(!atlas_core::has_index(Path::new(&root)));
        assert!(!ws.session().unwrap().auto.load(Ordering::Acquire));
        assert!(Arc::ptr_eq(&watcher, &ws.session_by_key(&other).unwrap()));
        fs::remove_dir(&registry_lock).unwrap();
        register_project_entry(&ws, &root).unwrap();
        assert_eq!(ws.session().unwrap().progress.lock().unwrap().phase, "idle");
        assert!(Config::read(Path::new(&root)).unwrap().auto_update);
        ws.stop_all();
    }

    #[test]
    fn remove_from_list_preserves_data_and_other_watcher() {
        use atlas_core::memory;
        let dir = tempfile::tempdir().unwrap();
        let ws = test_workspace(dir.path());
        let (a, key_a) = add_repo(&ws, &dir.path().join("a/shared"));
        let (b, key_b) = add_repo(&ws, &dir.path().join("b/shared"));
        let other = ws.session_by_key(&key_b).unwrap();
        let root = Path::new(&a);
        *ws.selected.lock().unwrap() = Some(key_a.clone());
        memory::record(
            root,
            memory::RecordMemoryInput {
                kind: "decision".into(),
                title: "Keep this decision".into(),
                summary: "Test".into(),
                details: String::new(),
                anchors: vec![],
                tags: vec![],
                agent: "test".into(),
            },
        )
        .unwrap();
        memory::add_convention(root, "Keep this rule").unwrap();
        let data = atlas_core::index_dir(root);
        fs::write(data.join("personal.txt"), b"unrelated").unwrap();
        let snapshot = || {
            [
                "memory/decisions.jsonl",
                "memory/conventions.json",
                "config.json",
                "personal.txt",
            ]
            .map(|file| fs::read(data.join(file)).unwrap())
        };
        let before = snapshot();
        let result = remove_from_list(&ws, &a, false).unwrap();
        assert_eq!(result["closed_active"], true);
        assert_eq!(result["deleted_index"], false);
        assert!(ws.selected.lock().unwrap().is_none());
        assert!(ws.session_by_key(&key_a).is_none());
        assert!(Arc::ptr_eq(&other, &ws.session_by_key(&key_b).unwrap()));
        assert!(!other.stopped.load(Ordering::Acquire));
        let saved = test_workspace(dir.path());
        let list = saved.recents.lock().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].root, b);
        assert!(atlas_core::overview(root).is_ok());
        assert_eq!(snapshot(), before);
        register_project_entry(&ws, &a).unwrap();
        ws.stop_all();
        assert_eq!(snapshot(), before);
        let entries = memory::read_all_entries(root).unwrap();
        assert_eq!(entries[0].title, "Keep this decision");
    }

    #[test]
    fn remove_from_list_rejects_delete_and_failed_writes_before_stopping() {
        let dir = tempfile::tempdir().unwrap();
        let ws = test_workspace(dir.path());
        let (root, key) = add_repo(&ws, &dir.path().join("repo"));
        *ws.selected.lock().unwrap() = Some(key.clone());
        let session = ws.session().unwrap();
        let before = fs::read(&ws.recents_path).unwrap();
        let err = remove_from_list(&ws, &root, true).unwrap_err();
        assert!(err.contains("disabled"));
        assert_eq!(fs::read(&ws.recents_path).unwrap(), before);
        assert!(atlas_core::has_index(Path::new(&root)));

        // Prevent writes even when tests run under a privileged account.
        let lock = ws.recents_path.with_extension("json.lock");
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        assert!(remove_from_list(&ws, &root, false).is_err());
        assert!(register_project_entry(&ws, dir.path().to_str().unwrap()).is_err());
        assert_eq!(fs::read(&ws.recents_path).unwrap(), before);
        assert_eq!(ws.recents.lock().unwrap().len(), 1);
        assert!(Arc::ptr_eq(&session, &ws.session().unwrap()));
        assert!(!session.stopped.load(Ordering::Acquire));
        ws.stop_all();
        let restarted = test_workspace(dir.path());
        restarted.start_background_recents();
        let resumed = restarted.session_by_key(&key).unwrap();
        assert!(resumed.auto.load(Ordering::Acquire));
        fs::remove_dir(&lock).unwrap();
        remove_from_list(&restarted, &root, false).unwrap();
        assert!(resumed.stopped.load(Ordering::Acquire));
        assert!(test_workspace(dir.path())
            .recents
            .lock()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn remove_from_list_keeps_concurrent_additions_and_handles_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let ws = test_workspace(dir.path());
        let missing = dir.path().join("missing");
        let path = missing.to_str().unwrap();
        let entry = |root: &str| ProjectEntry {
            root: root.into(),
            name: "shared".into(),
            auto_update: false,
        };
        persist_recents(&ws, |list| {
            list.push(entry(path));
            Ok(())
        })
        .unwrap();
        update_registered_projects(&ws.recents_path, |list| {
            list.push(entry("other"));
            Ok(())
        })
        .unwrap();
        remove_from_list(&ws, path, false).unwrap();
        assert!(!missing.exists());
        assert_eq!(ws.recents.lock().unwrap()[0].root, "other");
        fs::write(&ws.recents_path, b"invalid").unwrap();
        assert!(remove_from_list(&ws, "other", false).is_err());
        assert_eq!(fs::read(&ws.recents_path).unwrap(), b"invalid");
    }

    #[test]
    fn multi_repo_sessions_watch_and_auto_update_concurrently() {
        let base = std::env::temp_dir().join(format!(
            "codeatlas-multirepo-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();

        let workspace = test_workspace(&base);

        let mut repos = Vec::new();
        for idx in 0..3 {
            let repo = base.join(format!("repo_{idx}"));
            fs::create_dir_all(repo.join("src")).unwrap();
            fs::write(
                repo.join("src/lib.rs"),
                format!("pub fn initial_{idx}() -> usize {{ {idx} }}\n"),
            )
            .unwrap();
            let (registered_root, key) =
                register_project_entry(&workspace, &repo.display().to_string()).unwrap();
            *workspace.selected.lock().unwrap() = Some(key);
            repos.push((PathBuf::from(registered_root), idx));
        }

        // Simulate user returning to the All Repositories view (or minimizing to tray)
        *workspace.selected.lock().unwrap() = None;
        assert_eq!(workspace.sessions.lock().unwrap().len(), 3);

        // Wait for initial indexing of all 3 repositories to reach "ready"
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let all_ready = repos.iter().all(|(r, _)| {
                let key = norm_project_key(&r.display().to_string());
                workspace
                    .session_by_key(&key)
                    .is_some_and(|s| s.progress.lock().unwrap().phase == "ready")
            });
            if all_ready {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for initial multi-repo index"
            );
            std::thread::sleep(Duration::from_millis(100));
        }

        let initial_revs: Vec<u64> = repos
            .iter()
            .map(|(r, _)| atlas_core::overview(r).unwrap().revision)
            .collect();

        // Give watchers a brief moment and modify all 3 repositories concurrently on disk
        std::thread::sleep(Duration::from_millis(250));
        for (r, idx) in &repos {
            fs::write(
                r.join("src/lib.rs"),
                format!(
                    "pub fn initial_{idx}() -> usize {{ {idx} }}\npub fn live_added_{idx}() -> usize {{ 42 }}\n"
                ),
            )
            .unwrap();
        }

        // Verify all 3 repositories detect file changes and auto-update their SQLite indexes
        let update_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let all_updated = repos.iter().enumerate().all(|(i, (r, idx))| {
                let Ok(ov) = atlas_core::overview(r) else {
                    return false;
                };
                if ov.revision <= initial_revs[i] {
                    return false;
                }
                atlas_core::search(r, &format!("live_added_{idx}"), 5)
                    .map(|hits| !hits.is_empty())
                    .unwrap_or(false)
            });
            if all_updated {
                break;
            }
            assert!(
                Instant::now() < update_deadline,
                "Timed out waiting for concurrent background watcher updates"
            );
            std::thread::sleep(Duration::from_millis(150));
        }

        workspace.stop_all();
        let _ = fs::remove_dir_all(&base);
    }
}
