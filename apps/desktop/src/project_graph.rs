use super::{check_query_root, error, with_project, AppHandle, AppResult, State, Value, Workspace};
use anyhow::{ensure, Context};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};
use tauri::ipc::{InvokeBody, Request};
use tauri_plugin_dialog::DialogExt;

#[tauri::command]
pub async fn graph_path(
    workspace: State<'_, Workspace>,
    project: String,
    from: String,
    to: String,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        check_query_root(root, &project)?;
        atlas_core::inspect_path(root, &from, &to, 6)
    })
    .await
}

fn source_path(root: &Path, relative: &str) -> anyhow::Result<PathBuf> {
    ensure!(
        Path::new(relative)
            .components()
            .all(|p| matches!(p, std::path::Component::Normal(_))),
        "Invalid source path"
    );
    let path = root.join(relative);
    let file = path.canonicalize()?;
    ensure!(
        file.starts_with(root.canonicalize()?) && file.is_file(),
        "Source outside project or unavailable"
    );
    // Preserve the normal Windows drive path for Explorer and editor CLIs.
    Ok(path)
}

#[cfg(windows)]
fn editor_command(editor: &str) -> anyhow::Result<Command> {
    let name = match editor {
        "code" => r"Microsoft VS Code\Code.exe",
        "cursor" => r"cursor\Cursor.exe",
        _ => anyhow::bail!("Unsupported editor"),
    };
    let user = std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs"));
    let system = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let exe = [user, system]
        .into_iter()
        .flatten()
        .map(|p| p.join(name))
        .find(|p| p.is_absolute() && p.is_file())
        .context("Editor unavailable")?;
    Ok(Command::new(exe))
}

#[tauri::command]
pub async fn open_graph_location(
    workspace: State<'_, Workspace>,
    project: String,
    id: String,
    editor: String,
) -> AppResult<Value> {
    with_project(workspace, move |root| {
        check_query_root(root, &project)?;
        let node = atlas_core::get_node(root, &id)?;
        ensure!(node.id == id, "Unknown node");
        let file = source_path(root, &node.span.path)?;
        let dir = file.parent().context("Missing folder")?;
        if editor == "folder" {
            #[cfg(windows)]
            let opener =
                PathBuf::from(std::env::var_os("SystemRoot").context("Missing system root")?)
                    .join("explorer.exe");
            #[cfg(target_os = "macos")]
            let opener = "open";
            #[cfg(not(any(windows, target_os = "macos")))]
            let opener = "xdg-open";
            Command::new(opener).arg(dir).spawn()?;
        } else {
            ensure!(
                matches!(editor.as_str(), "code" | "cursor"),
                "Unsupported editor"
            );
            #[cfg(windows)]
            let mut command = editor_command(&editor)?;
            #[cfg(not(windows))]
            let mut command = Command::new(editor);
            command
                .arg("--goto")
                .arg(format!(
                    "{}:{}",
                    file.display(),
                    node.span.start_line.max(1)
                ))
                .spawn()?;
        }
        Ok(())
    })
    .await
}

fn write_png(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png")),
        "Expected .png"
    );
    let mut file = std::fs::File::create_new(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[tauri::command]
pub async fn save_graph_png(app: AppHandle, request: Request<'_>) -> AppResult<Option<PathBuf>> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("Expected PNG".into());
    };
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() > 64 * 1024 * 1024 {
        return Err("Invalid PNG or larger than 64 MiB".into());
    }
    let bytes = bytes.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(file) = app
            .dialog()
            .file()
            .add_filter("PNG", &["png"])
            .set_file_name("CodeAtlas.png")
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = file.into_path().map_err(error)?;
        write_png(&path, &bytes).map_err(error)?;
        Ok(Some(path))
    })
    .await
    .map_err(error)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_requires_an_existing_file_inside_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("demo.rs");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(source_path(&root, "demo.rs").unwrap(), path);
        assert!(source_path(&root, "../repo/demo.rs").is_err());
        assert!(source_path(&root, path.to_str().unwrap()).is_err());
        assert!(source_path(&root, "missing.rs").is_err());
        assert!(source_path(temp.path(), "repo").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn editor_rejects_arbitrary_programs() {
        assert!(editor_command("other.exe").is_err());
        assert!(editor_command("code --extra").is_err());
    }

    #[test]
    fn graph_export_requires_a_new_png() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join("view.png");
        write_png(&path, b"first").unwrap();
        assert!(write_png(&path, b"replacement").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert!(write_png(&root.join("view.exe"), b"other").is_err());
    }
}
