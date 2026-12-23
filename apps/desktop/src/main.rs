#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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

fn default_auto_update() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
struct ProjectEntry {
    root: String,
    name: String,
    #[serde(default = "default_auto_update")]
    auto_update: bool,
}

#[derive(Clone, Serialize)]
struct ProjectSummary {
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
        let _ = self.session.refresh.try_send(());
        let _ = self.worker.join();
    }
}

struct Workspace {
    selected: Mutex<Option<String>>,
    sessions: Mutex<BTreeMap<String, ActiveSession>>,
    recents: Mutex<Vec<ProjectEntry>>,
    recents_path: PathBuf,
    update_gate: Arc<Mutex<()>>,
}

struct Session {
    root: PathBuf,
    progress: Mutex<Progress>,
    auto: AtomicBool,
    stopped: AtomicBool,
    cancelled: AtomicBool,
    refresh: SyncSender<()>,
    update_gate: Arc<Mutex<()>>,
}

fn norm_project_key(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    let stripped = trimmed.trim_end_matches('/');
    if cfg!(windows) {
        stripped.to_lowercase()
    } else {
        stripped.to_string()
    }
}

fn same_project_path(left: &str, right: &str) -> bool {
    norm_project_key(left) == norm_project_key(right)
}

fn persist_recents(path: &Path, recents: &[ProjectEntry]) {
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_ok() {
            if let Ok(data) = serde_json::to_vec_pretty(recents) {
                let _ = fs::write(path, data);
            }
        }
    }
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
                let _ = session.refresh.try_send(());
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
            let has_existing_index = atlas_core::has_index(&valid_root);
            let preferred_auto =
                resolve_auto_preference(&valid_root, Some(entry.auto_update)).unwrap_or(false);
            // Never silently create `.codeatlas` on cold startup in an unindexed directory;
            // automatically watch and refresh all repositories that have an index and auto_update on.
            let active_auto = preferred_auto && has_existing_index;
            self.ensure_session(valid_root, active_auto, active_auto, has_existing_index);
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

    fn run(&self, requested: Receiver<()>, mut manual: bool) {
        let dirty = Arc::new(AtomicBool::new(false));
        let mut watcher: Option<RecommendedWatcher> = None;
        let mut watch_error: Option<String> = None;
        let mut dirty_since = None;
        let mut fallback_checked = Instant::now();

        while !self.stopped.load(Ordering::Acquire) {
            let auto_enabled = self.auto.load(Ordering::Acquire);
            if auto_enabled && watcher.is_none() && watch_error.is_none() {
                match self.watch(Arc::clone(&dirty)) {
                    Ok(w) => watcher = Some(w),
                    Err(err) => watch_error = Some(err.to_string()),
                }
            } else if !auto_enabled && (watcher.is_some() || watch_error.is_some()) {
                watcher = None;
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
                let result = if self.cancelled.load(Ordering::Acquire) {
                    Err(anyhow::anyhow!("Indexing cancelled"))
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
                drop(gate_guard);

                if result.is_ok() {
                    let desired_auto = self.auto.load(Ordering::Acquire);
                    if let Ok(mut cfg) = Config::read(&self.root) {
                        if cfg.auto_update != desired_auto {
                            cfg.auto_update = desired_auto;
                            let _ = cfg.write(&self.root);
                        }
                    }
                }
                if let Err(error) = result {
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
                fallback_checked = Instant::now();
            }
            let wait_ms = if dirty_since.is_some() {
                200
            } else if auto_enabled {
                350
            } else {
                800
            };
            manual = requested
                .recv_timeout(Duration::from_millis(wait_ms))
                .is_ok();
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

#[tauri::command]
fn recent_projects(workspace: State<'_, Workspace>) -> Vec<ProjectSummary> {
    let entries = workspace.recents.lock().unwrap().clone();
    entries
        .into_iter()
        .map(|entry| {
            let key = norm_project_key(&entry.root);
            let indexed = atlas_core::has_index(Path::new(&entry.root));
            if let Some(session) = workspace.session_by_key(&key) {
                let progress = session.progress.lock().unwrap().clone();
                let auto_active = session.auto.load(Ordering::Acquire);
                ProjectSummary {
                    root: entry.root,
                    name: entry.name,
                    auto_update: auto_active,
                    indexed,
                    phase: progress.phase,
                    current: progress.current,
                    total: progress.total,
                    message: progress.message,
                }
            } else {
                ProjectSummary {
                    root: entry.root,
                    name: entry.name,
                    auto_update: entry.auto_update && indexed,
                    indexed,
                    phase: if indexed {
                        "ready".into()
                    } else {
                        "idle".into()
                    },
                    current: 0,
                    total: 0,
                    message: if indexed {
                        "Index ready".into()
                    } else {
                        "Not indexed yet".into()
                    },
                }
            }
        })
        .collect()
}

fn register_project_entry(workspace: &Workspace, raw_root: &str) -> AppResult<(String, String)> {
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

    if has_config {
        if let Ok(mut cfg) = Config::read(&root) {
            if cfg.auto_update != auto {
                cfg.auto_update = auto;
                let _ = cfg.write(&root);
            }
        }
    }

    let project = ProjectEntry {
        root: root_str,
        name: atlas_core::project_name(&root),
        auto_update: auto,
    };
    let keep_keys: Vec<String> = {
        let mut recents = workspace.recents.lock().unwrap();
        recents.retain(|entry| !same_project_path(&entry.root, &project.root));
        recents.insert(0, project.clone());
        recents.truncate(MAX_RECENT_PROJECTS);
        persist_recents(&workspace.recents_path, &recents);
        recents
            .iter()
            .map(|entry| norm_project_key(&entry.root))
            .collect()
    };
    workspace.prune_evicted_sessions(&keep_keys);

    let already_watching = workspace
        .session_by_key(&key)
        .is_some_and(|s| s.auto.load(Ordering::Acquire) && has_existing_index);
    workspace.ensure_session(root, auto, auto && !already_watching, has_existing_index);
    Ok((project.root, key))
}

#[tauri::command]
fn open_project(workspace: State<'_, Workspace>, root: String) -> AppResult<String> {
    let (project_root, key) = register_project_entry(&workspace, &root)?;
    *workspace.selected.lock().unwrap() = Some(key);
    Ok(project_root)
}

#[tauri::command]
fn watch_projects(workspace: State<'_, Workspace>, roots: Vec<String>) -> AppResult<Vec<String>> {
    let mut added = Vec::with_capacity(roots.len());
    // Insert in reverse so the first picked folder ends up at the top of recents.
    for raw in roots.iter().rev() {
        let (project_root, _) = register_project_entry(&workspace, raw)?;
        added.push(project_root);
    }
    added.reverse();
    Ok(added)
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
) -> AppResult<Value> {
    let canonical = atlas_core::project_root(Path::new(&root)).ok();
    let match_str = canonical
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| root.clone());
    let key_primary = norm_project_key(&match_str);
    let key_raw = norm_project_key(&root);

    let mut was_selected = false;
    {
        let mut selected = workspace.selected.lock().unwrap();
        if selected
            .as_ref()
            .is_some_and(|sel| sel == &key_primary || sel == &key_raw)
        {
            *selected = None;
            was_selected = true;
        }
    }

    workspace.stop_key(&key_primary);
    if key_raw != key_primary {
        workspace.stop_key(&key_raw);
    }

    {
        let mut recents = workspace.recents.lock().unwrap();
        recents.retain(|entry| {
            !same_project_path(&entry.root, &match_str) && !same_project_path(&entry.root, &root)
        });
        persist_recents(&workspace.recents_path, &recents);
    }

    let mut deleted_index = false;
    if delete_index.unwrap_or(false) {
        if let Some(valid_root) = canonical {
            deleted_index = atlas_core::remove_index_dir(&valid_root).map_err(error)?;
        }
    }
    Ok(json!({
        "removed": true,
        "closed_active": was_selected,
        "deleted_index": deleted_index,
    }))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedWindowState {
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
        if s.width >= 600 && s.height >= 450 {
            let _ = win.set_size(Size::Physical(PhysicalSize::new(s.width, s.height)));
        }
        let pos_on_monitor = s.has_position
            && win.available_monitors().ok().is_some_and(|monitors| {
                monitors.iter().any(|m| {
                    let mp = m.position();
                    let ms = m.size();
                    let right = mp.x + (ms.width as i32);
                    let bottom = mp.y + (ms.height as i32);
                    let anchor_x = s.x.saturating_add(120);
                    let anchor_y = s.y.saturating_add(60);
                    anchor_x >= mp.x && anchor_x < right && anchor_y >= mp.y && anchor_y < bottom
                })
            });
        if pos_on_monitor {
            let _ = win.set_position(Position::Physical(PhysicalPosition::new(s.x, s.y)));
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
    if let Some(target_root) = root {
        let valid_root = atlas_core::project_root(Path::new(&target_root)).map_err(error)?;
        let key = norm_project_key(&valid_root.display().to_string());
        if let Some(existing) = workspace.session_by_key(&key) {
            return Ok(existing);
        }
        let saved_auto = workspace
            .recents
            .lock()
            .unwrap()
            .iter()
            .find(|entry| norm_project_key(&entry.root) == key)
            .map(|entry| entry.auto_update);
        let has_existing_index = atlas_core::has_index(&valid_root);
        let auto = resolve_auto_preference(&valid_root, saved_auto)? && has_existing_index;
        Ok(workspace.ensure_session(valid_root, auto, false, has_existing_index))
    } else {
        workspace.session()
    }
}

#[tauri::command]
fn start_index(workspace: State<'_, Workspace>, root: Option<String>) -> AppResult<()> {
    let session = resolve_target_session(&workspace, root)?;
    let _ = session.refresh.try_send(());
    Ok(())
}

#[tauri::command]
fn update_all_projects(workspace: State<'_, Workspace>) -> AppResult<usize> {
    let entries = workspace.recents.lock().unwrap().clone();
    let mut queued = 0usize;
    for entry in entries {
        let candidate = Path::new(&entry.root);
        if !candidate.is_dir() {
            continue;
        }
        let Ok(valid_root) = atlas_core::project_root(candidate) else {
            continue;
        };
        let has_existing_index = atlas_core::has_index(&valid_root);
        if !entry.auto_update && !has_existing_index {
            continue;
        }
        let session =
            workspace.ensure_session(valid_root, entry.auto_update, false, has_existing_index);
        let _ = session.refresh.try_send(());
        queued += 1;
    }
    Ok(queued)
}

#[tauri::command]
fn cancel_index(workspace: State<'_, Workspace>, root: Option<String>) -> AppResult<()> {
    let session = resolve_target_session(&workspace, root)?;
    session.cancelled.store(true, Ordering::Release);
    Ok(())
}

#[tauri::command]
fn set_auto_update(
    workspace: State<'_, Workspace>,
    enabled: bool,
    root: Option<String>,
) -> AppResult<()> {
    let session = resolve_target_session(&workspace, root)?;
    let root_str = session.root.display().to_string();

    // Always persist in global desktop project settings so deleting .codeatlas never resets this
    {
        let mut recents = workspace.recents.lock().unwrap();
        if let Some(entry) = recents
            .iter_mut()
            .find(|entry| same_project_path(&entry.root, &root_str))
        {
            entry.auto_update = enabled;
        }
        persist_recents(&workspace.recents_path, &recents);
    }

    // Only write into <repo>/.codeatlas/config.json if .codeatlas already exists on disk
    // (unless enabling auto-update, which triggers an index build anyway)
    let index_exists = atlas_core::index_dir(&session.root).is_dir();
    if index_exists {
        let mut config = Config::read(&session.root).map_err(error)?;
        config.auto_update = enabled;
        config.write(&session.root).map_err(error)?;
    }

    session.auto.store(enabled, Ordering::Release);
    if enabled {
        let _ = session.refresh.try_send(());
    } else {
        let mut progress = session.progress.lock().unwrap();
        if progress.phase == "idle" {
            progress.message = "Auto-update off · click Index to build .codeatlas".into();
        } else if progress.phase == "ready" {
            progress.message = "Auto-update off · index ready".into();
        }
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

#[tauri::command]
fn agent_setup_status() -> AppResult<Value> {
    let overview = atlas_core::setup::setup_overview().map_err(error)?;
    to_value(overview).map_err(error)
}

#[tauri::command]
fn connect_agent_clients(client: String) -> AppResult<Value> {
    let cli_path = atlas_core::setup::resolve_cli_binary();
    let configured =
        atlas_core::setup::configure_agent_clients(&client, &cli_path, false).map_err(error)?;
    to_value(configured).map_err(error)
}

#[tauri::command]
fn install_global_guide(target: String) -> AppResult<Value> {
    let installed = atlas_core::setup::install_global_agent_guide(&target).map_err(error)?;
    to_value(installed).map_err(error)
}

#[tauri::command]
fn add_cli_to_path() -> AppResult<Value> {
    let cli_path = atlas_core::setup::resolve_cli_binary();
    let status = atlas_core::setup::install_cli_to_path(&cli_path).map_err(error)?;
    to_value(status).map_err(error)
}

async fn with_project<T, F>(workspace: State<'_, Workspace>, action: F) -> AppResult<Value>
where
    T: Serialize,
    F: FnOnce(&Path) -> anyhow::Result<T> + Send + 'static,
{
    let session = workspace.session()?;
    tauri::async_runtime::spawn_blocking(move || {
        let data = action(&session.root).map_err(error)?;
        to_value(data).map_err(error)
    })
    .await
    .map_err(error)?
}

#[tauri::command]
async fn project_overview(workspace: State<'_, Workspace>) -> AppResult<Value> {
    with_project(workspace, atlas_core::overview).await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn project_graph(
    workspace: State<'_, Workspace>,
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
    with_project(workspace, move |root| atlas_core::graph(root, options)).await
}

#[tauri::command]
async fn project_search(
    workspace: State<'_, Workspace>,
    query: String,
    limit: Option<usize>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::search(root, &query, limit.unwrap_or(30))
    })
    .await
}

#[tauri::command]
async fn project_source(
    workspace: State<'_, Workspace>,
    path: String,
    start_line: Option<u32>,
    end_line: Option<u32>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::source(root, &path, start_line, end_line)
    })
    .await
}

#[tauri::command]
async fn project_context(
    workspace: State<'_, Workspace>,
    query: String,
    max_tokens: Option<usize>,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::context(root, &query, max_tokens.unwrap_or(1_500))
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

#[tauri::command]
async fn install_agent_guide(workspace: State<'_, Workspace>, target: String) -> AppResult<Value> {
    with_project(workspace, move |root| {
        atlas_core::install_agent_guide(root, &target)
    })
    .await
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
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
                        tracker.capture_window(window);
                        tracker.flush();
                        api.prevent_close();
                        let _ = window.hide();
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            recent_projects,
            open_project,
            watch_projects,
            close_project,
            remove_project,
            quit_app,
            project_status,
            start_index,
            update_all_projects,
            cancel_index,
            set_auto_update,
            mcp_config_snippet,
            agent_setup_status,
            connect_agent_clients,
            install_global_guide,
            add_cli_to_path,
            project_overview,
            project_graph,
            project_search,
            project_source,
            project_context,
            project_changes,
            project_metrics,
            install_agent_guide
        ])
        .run(tauri::generate_context!())
        .expect("CodeAtlas desktop failed");
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let workspace = Workspace {
            selected: Mutex::new(None),
            sessions: Mutex::new(BTreeMap::new()),
            recents: Mutex::new(Vec::new()),
            recents_path: base.join("projects.json"),
            update_gate: Arc::new(Mutex::new(())),
        };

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
