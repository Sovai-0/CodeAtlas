#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use atlas_core::{Config, GraphOptions, IndexJob, Progress};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{json, to_value, Value};
use std::{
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
    AppHandle, Manager, State, WindowEvent,
};

type AppResult<T> = Result<T, String>;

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

struct ActiveSession {
    session: Arc<Session>,
    worker: JoinHandle<()>,
}

struct Workspace {
    active: Mutex<Option<ActiveSession>>,
    recents: Mutex<Vec<ProjectEntry>>,
    recents_path: PathBuf,
}

struct Session {
    root: PathBuf,
    progress: Mutex<Progress>,
    auto: AtomicBool,
    stopped: AtomicBool,
    cancelled: AtomicBool,
    refresh: SyncSender<()>,
}

fn same_project_path(left: &str, right: &str) -> bool {
    let norm = |p: &str| {
        let trimmed = p.trim().replace('\\', "/");
        let stripped = trimmed.trim_end_matches('/');
        if cfg!(windows) {
            stripped.to_lowercase()
        } else {
            stripped.to_string()
        }
    };
    norm(left) == norm(right)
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

impl Workspace {
    fn session(&self) -> AppResult<Arc<Session>> {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .map(|entry| Arc::clone(&entry.session))
            .ok_or_else(|| "Open a project folder first".into())
    }

    fn stop(&self) {
        let current = self.active.lock().unwrap().take();
        if let Some(active) = current {
            active.session.stopped.store(true, Ordering::Release);
            active.session.cancelled.store(true, Ordering::Release);
            let _ = active.session.refresh.try_send(());
            let _ = active.worker.join();
        }
    }

    fn stop_if_matching(&self, target_root: &str) -> bool {
        let matches = self.active.lock().unwrap().as_ref().is_some_and(|entry| {
            same_project_path(&entry.session.root.display().to_string(), target_root)
        });
        if matches {
            self.stop();
        }
        matches
    }
}

impl Session {
    fn start(root: PathBuf, auto: bool, has_existing_index: bool) -> ActiveSession {
        let (refresh, requested) = mpsc::sync_channel(1);
        let initial_progress = if auto {
            Progress {
                phase: "scanning".into(),
                message: "Checking project files".into(),
                ..Progress::default()
            }
        } else if has_existing_index {
            Progress {
                phase: "ready".into(),
                message: "Auto-update off · index ready".into(),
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
        });
        let worker_session = Arc::clone(&session);
        let worker = std::thread::spawn(move || worker_session.run(requested, auto));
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
                let result = atlas_core::update(
                    &self.root,
                    IndexJob {
                        cancelled: &self.cancelled,
                        rebuild: false,
                        progress: &|progress| {
                            *self.progress.lock().unwrap() = progress;
                        },
                    },
                );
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
                }
                fallback_checked = Instant::now();
            }
            manual = requested.recv_timeout(Duration::from_millis(250)).is_ok();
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
fn recent_projects(workspace: State<'_, Workspace>) -> Vec<ProjectEntry> {
    workspace.recents.lock().unwrap().clone()
}

#[tauri::command]
fn open_project(workspace: State<'_, Workspace>, root: String) -> AppResult<String> {
    let root = atlas_core::project_root(Path::new(&root)).map_err(error)?;
    let root_str = root.display().to_string();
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

    let auto = if has_config {
        let disk_auto = Config::read(&root).map_err(error)?.auto_update;
        // Respect explicit false stored in desktop preferences if config was recreated with defaults
        match saved_auto {
            Some(false) if !disk_auto => false,
            Some(saved) => saved && disk_auto,
            None => disk_auto,
        }
    } else {
        saved_auto.unwrap_or(true)
    };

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
    {
        let mut recents = workspace.recents.lock().unwrap();
        recents.retain(|entry| !same_project_path(&entry.root, &project.root));
        recents.insert(0, project.clone());
        recents.truncate(20);
        persist_recents(&workspace.recents_path, &recents);
    }
    workspace.stop();
    *workspace.active.lock().unwrap() = Some(Session::start(root, auto, has_existing_index));
    Ok(project.root)
}

#[tauri::command]
fn close_project(workspace: State<'_, Workspace>) {
    workspace.stop();
}

#[tauri::command]
fn remove_project(
    workspace: State<'_, Workspace>,
    root: String,
    delete_index: Option<bool>,
) -> AppResult<Value> {
    let canonical = atlas_core::project_root(Path::new(&root)).ok();
    let match_key = canonical
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| root.clone());

    let was_open = workspace.stop_if_matching(&match_key) || workspace.stop_if_matching(&root);
    {
        let mut recents = workspace.recents.lock().unwrap();
        recents.retain(|entry| {
            !same_project_path(&entry.root, &match_key) && !same_project_path(&entry.root, &root)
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
        "closed_active": was_open,
        "deleted_index": deleted_index,
    }))
}

#[tauri::command]
fn quit_app(app: AppHandle, workspace: State<'_, Workspace>) {
    workspace.stop();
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

#[tauri::command]
fn start_index(workspace: State<'_, Workspace>) -> AppResult<()> {
    let session = workspace.session()?;
    let _ = session.refresh.try_send(());
    Ok(())
}

#[tauri::command]
fn cancel_index(workspace: State<'_, Workspace>) -> AppResult<()> {
    workspace
        .session()?
        .cancelled
        .store(true, Ordering::Release);
    Ok(())
}

#[tauri::command]
fn set_auto_update(workspace: State<'_, Workspace>, enabled: bool) -> AppResult<()> {
    let session = workspace.session()?;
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
fn mcp_config_snippet(workspace: State<'_, Workspace>) -> AppResult<Value> {
    let session = workspace.session()?;
    let root = session.root.display().to_string();
    let root_slash = root.replace('\\', "/");
    let exe_name = if cfg!(windows) {
        "codeatlas.exe"
    } else {
        "codeatlas"
    };
    let cli_path = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            let dir = exe.parent()?;
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
            let resources = dir.join("resources").join(exe_name);
            if resources.is_file() {
                return Some(resources);
            }
            None
        })
        .unwrap_or_else(|| PathBuf::from(exe_name));
    let cli_str = cli_path.display().to_string();
    let cli_slash = cli_str.replace('\\', "/");

    let json_snippet = serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "codeatlas": {
                "command": cli_slash,
                "args": ["serve", "--project", root_slash]
            }
        }
    }))
    .unwrap_or_default();

    // Codex: one global entry without --project; the server auto-detects the indexed
    // workspace per chat and stays silent in folders without `.codeatlas/index.db`.
    let toml_snippet = format!(
        "[mcp_servers.codeatlas]\ncommand = '{}'\nargs = ['serve']\n",
        cli_str.replace('\'', "''"),
    );

    Ok(json!({
        "binary": cli_str,
        "json": json_snippet,
        "toml": toml_snippet,
    }))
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
            let recents_path = app.path().app_config_dir()?.join("projects.json");
            let recents = fs::read(&recents_path)
                .ok()
                .and_then(|data| serde_json::from_slice(&data).ok())
                .unwrap_or_default();
            app.manage(Workspace {
                active: Mutex::new(None),
                recents: Mutex::new(recents),
                recents_path,
            });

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
                        app.state::<Workspace>().stop();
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
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            recent_projects,
            open_project,
            close_project,
            remove_project,
            quit_app,
            project_status,
            start_index,
            cancel_index,
            set_auto_update,
            mcp_config_snippet,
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
