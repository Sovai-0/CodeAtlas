use super::tests::{add_repo, test_workspace};
use super::*;

#[test]
fn dashboard_failed_watcher_can_retry_without_changing_the_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = atlas_core::project_root(tmp.path())
        .unwrap()
        .join("missing");
    let active = Session::start(root.clone(), true, false, false, Arc::new(Mutex::new(())));
    let session = &active.session;
    let deadline = Instant::now() + Duration::from_secs(8);
    while session.watch_error.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline, "Expected watcher startup error");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!session.watching.load(Ordering::Acquire));
    assert!(session.watch_result().is_err());
    assert!(session.auto.load(Ordering::Acquire));
    fs::create_dir(&root).unwrap();
    session.retry_watch.store(true, Ordering::Release);
    tauri::async_runtime::block_on(request_index(session.clone(), true)).unwrap();
    assert!(session.watching.load(Ordering::Acquire));
    assert!(session.watch_result().is_ok());
    assert!(session.watch_error.lock().unwrap().is_none());
    active.stop();
}

#[test]
fn dashboard_limit_preserves_all_entries_and_rejects_unlisted_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = test_workspace(tmp.path());
    let paths: Vec<_> = (0..=MAX_RECENT_PROJECTS)
        .map(|n| {
            let path = tmp.path().join(format!("папка{n}")).join("same");
            fs::create_dir_all(&path).unwrap();
            atlas_core::project_root(&path)
                .unwrap()
                .display()
                .to_string()
        })
        .collect();
    persist_recents(&ws, |entries| {
        entries.extend(paths[..50].iter().map(|root| ProjectEntry {
            name: "same".into(),
            root: root.clone(),
            auto_update: false,
        }));
        Ok(())
    })
    .unwrap();
    let prior = fs::read(&ws.recents_path).unwrap();
    assert!(register_project_entry(&ws, &paths[50])
        .unwrap_err()
        .contains("50"));
    assert!(resolve_target_session(&ws, Some(paths[50].clone())).is_err());
    assert_eq!(fs::read(&ws.recents_path).unwrap(), prior);
    assert!(!Path::new(&paths[50]).join(".codeatlas").exists());
    register_project_entry(&ws, &paths[0]).unwrap();
    assert_eq!(ws.recents.lock().unwrap().len(), 50);
    ws.stop_all();
}

#[test]
fn dashboard_rejects_an_invalid_config_without_changing_the_registry() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = test_workspace(tmp.path());
    let (root, key) = add_repo(&ws, &tmp.path().join("demo"));
    let before = fs::read(&ws.recents_path).unwrap();
    let config = Path::new(&root).join(".codeatlas/config.json");
    fs::write(&config, "invalid").unwrap();
    let session = ws.session_by_key(&key).unwrap();
    assert!(session
        .save_watch_config(false, || panic!("must not persist"))
        .is_err());
    assert!(ws
        .session_by_key(&key)
        .unwrap()
        .auto
        .load(Ordering::Acquire));
    assert_eq!(fs::read(&ws.recents_path).unwrap(), before);
    assert_eq!(fs::read_to_string(config).unwrap(), "invalid");
    ws.stop_all();
}

#[test]
fn dashboard_manual_update_keeps_pause_after_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = test_workspace(tmp.path());
    let path = tmp.path().join("paused");
    fs::create_dir_all(atlas_core::index_dir(&path)).unwrap();
    Config {
        auto_update: false,
        semantic_search: false,
        ..Config::default()
    }
    .write(&path)
    .unwrap();
    let (_, key) = register_project_entry(&ws, path.to_str().unwrap()).unwrap();
    let session = ws.session_by_key(&key).unwrap();
    fs::write(path.join("first.rs"), "fn first() {}").unwrap();
    tauri::async_runtime::block_on(request_index(session.clone(), true)).unwrap();
    let first = session.last_index().unwrap();
    fs::write(session.root.join("second.rs"), "fn second() {}").unwrap();
    tauri::async_runtime::block_on(request_index(session.clone(), true)).unwrap();
    assert!(!session.auto.load(Ordering::Acquire));
    assert!(!session.watching.load(Ordering::Acquire));
    let last = session.last_index().unwrap();
    assert!(last.revision > first.revision);
    assert_eq!(last.added, 1);
    assert!(!Config::read(&session.root).unwrap().auto_update);
    ws.stop_all();
    let restarted = test_workspace(tmp.path());
    restarted.start_background_recents();
    let session = restarted.session_by_key(&key).unwrap();
    assert!(!session.auto.load(Ordering::Acquire));
    assert!(!restarted.recents.lock().unwrap()[0].auto_update);
    restarted.stop_all();
}
