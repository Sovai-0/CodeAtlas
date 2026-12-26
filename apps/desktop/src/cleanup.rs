use super::*;
use atlas_core::cleanup as core;

#[tauri::command]
pub(super) async fn preview_cleanup(
    workspace: State<'_, Workspace>,
    project: PathBuf,
    full: bool,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        anyhow::ensure!(project == root, "Project changed");
        if full {
            core::full_preview(root)
        } else {
            core::preview(root)
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub(super) project: PathBuf,
    pub(super) token: String,
    pub(super) full: bool,
    pub(super) folder: Option<PathBuf>,
    pub(super) forget: bool,
    pub(super) confirmation: String,
}

#[tauri::command]
pub(super) async fn apply_cleanup(app: AppHandle, request: Request) -> AppResult<Value> {
    tauri::async_runtime::spawn_blocking(move || apply(&app.state::<Workspace>(), request))
        .await
        .map_err(error)?
}

pub(super) fn apply(ws: &Workspace, request: Request) -> AppResult<Value> {
    let _guard = ws
        .maintenance
        .try_write()
        .map_err(|_| "Project operation in progress. Retry shortly.")?;
    let session = ws.session()?;
    let root = &session.root;
    let key = norm_project_key(&root.display().to_string());
    if *root != request.project
        || atlas_core::project_root(root).map_err(error)? != *root
        || !ws
            .recents
            .lock()
            .unwrap()
            .iter()
            .any(|p| norm_project_key(&p.root) == key)
    {
        return Err("Project changed. Open it again.".into());
    }
    if request.full && (request.confirmation != "DELETE" || request.folder.is_none()) {
        return Err("Confirm deletion and choose an external backup folder.".into());
    }
    let auto = session.auto.load(Ordering::Acquire);
    // The worker owns the watcher and any in-flight index connection. Join it
    // before taking cross-process locks, without holding the sessions mutex.
    if !ws.stop_key(&key) {
        return Err("Project session changed.".into());
    }
    // A slow overview or graph request can still own SQLite after the watcher exits.
    let _access = session.access.write().unwrap_or_else(|e| e.into_inner());
    let outcome = if request.full {
        core::delete_data(root, &request.token, request.folder.as_deref().unwrap()).map(Some)
    } else {
        core::clear(root, &request.token).map(|_| None)
    };
    let backup = match outcome {
        Ok(path) => path,
        Err(err) => {
            let safe = atlas_core::project_root(root).is_ok_and(|p| p == *root)
                && core::preview(root).is_ok_and(|v| !v.files.is_empty());
            ws.ensure_session(root.clone(), auto && safe, false, safe);
            return Err(format!(
                "{err:#}. Project retained. {}",
                if safe && auto {
                    "Watching resumed."
                } else {
                    "Watching paused."
                }
            ));
        }
    };
    let mut warning = None;
    let mut removed = false;
    if request.forget {
        match persist_recents(ws, |list| {
            list.retain(|p| norm_project_key(&p.root) != key);
            Ok(())
        }) {
            Ok(()) => {
                ws.selected
                    .lock()
                    .unwrap()
                    .take_if(|current| *current == key);
                removed = true;
            }
            Err(err) => warning = Some(format!("Cleanup completed. Project retained. {err}")),
        }
    }
    if !removed {
        ws.ensure_session(root.clone(), false, false, false);
    }
    Ok(json!({"removed":removed,"backup":backup,"warning":warning}))
}
