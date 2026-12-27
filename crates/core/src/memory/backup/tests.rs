use super::*;
use crate::exports;
use crate::{ContextLevel, ContextSession, IndexJob};
use std::sync::atomic::AtomicBool;

fn sample() -> Snapshot {
    let entries = KINDS
        .iter()
        .enumerate()
        .map(|(i, kind)| MemoryEntry {
            id: format!("entry-{i}"),
            kind: kind.to_string(),
            title: format!("orbitsignal {i}"),
            summary: "original".into(),
            details: "Сведения".into(),
            tags: vec!["sample".into()],
            created_at: 1,
            updated_at: 2,
            revision: 3,
            agent: "example".into(),
            anchors: vec![AnchorSnapshot {
                target: "removed.py".into(),
                sig_hash: "sig".into(),
                body_hash: "body".into(),
            }],
            status: if i == 1 { "archived" } else { "active" }.into(),
        })
        .collect();
    Snapshot {
        entries,
        conventions: Conventions {
            rules: vec!["Rule".into()],
            archived_rules: vec![],
            architecture_boundaries: vec!["Boundary".into()],
            preferred_patterns: BTreeMap::from([("a".into(), "b".into())]),
        },
    }
}

fn choices(root: &Path, file: &Path) -> Choices {
    Choices {
        token: preview(root, file).unwrap()["token"]
            .as_str()
            .unwrap()
            .into(),
        replace: vec![],
        exact: false,
    }
}

#[test]
fn editor_conflicts_and_cache() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(
        root.join("main.py"),
        "def orbitsignal():\n    return True\n",
    )?;
    crate::update(
        root,
        IndexJob {
            cancelled: &AtomicBool::new(false),
            progress: &|_| {},
            rebuild: true,
        },
    )?;
    let change = |v: &Value, c: Value| {
        editor::open(
            root,
            Some((
                v["token"].as_str().unwrap().to_string(),
                serde_json::from_value(c)?,
            )),
        )
    };
    let mut draft = json!({"title":"orbitsignal","summary":"original","details":"","kind":"decision","anchors":["orbitsignal"],"tags":["ux"]});
    let v = change(
        &editor::open(root, None)?,
        json!({"action":"create","draft":draft}),
    )?;
    let row = &v["rows"][0];
    let id = row["key"].as_str().unwrap().strip_prefix("note:").unwrap();
    assert_eq!(row["anchors"][0]["location"]["path"], "main.py");
    let mut session = ContextSession::default();
    let mut ask =
        || session.build_context_pack(root, "orbitsignal", ContextLevel::L2, 2000, None, &[]);
    assert_eq!(ask()?.memories.len(), 1);
    assert!(ask()?.repeat_unchanged);
    let archived = update_status(root, id, "archived")?;
    let pack = ask()?;
    assert!(!pack.repeat_unchanged && pack.memories.is_empty());
    draft["summary"] = json!("draft");
    let conflict = change(&v, json!({"action":"edit","key":row["key"],"draft":draft}))?;
    assert_eq!(conflict["conflict"], true);
    assert_eq!(read_all_entries(root)?, vec![archived.clone()]);
    let restore = json!({"action":"restore","key":row["key"]});
    let v = change(&conflict, restore)?;
    assert_eq!(ask()?.memories[0].entry.anchors, archived.anchors);
    let v = change(&v, json!({"action":"edit","key":row["key"],"draft":draft}))?;
    assert_eq!(ask()?.memories[0].entry.summary, "draft");
    let delete = json!({"action":"delete","key":row["key"],"confirmed":true});
    assert!(change(&v, delete.clone()).is_err());
    let v = change(&v, json!({"action":"archive","key":row["key"]}))?;
    assert!(change(
        &v,
        json!({"action":"delete","key":row["key"],"confirmed":false})
    )
    .is_err());
    let v = change(&v, delete)?;
    assert!(local_entries(root)?.is_empty());
    draft["kind"] = json!("convention");
    let v = change(&v, json!({"action":"create","draft":draft}))?;
    let v = change(&v, json!({"action":"archive","key":v["rows"][0]["key"]}))?;
    assert!(read_conventions(root)?.rules.is_empty());
    let folder = tempfile::tempdir()?;
    save(&Snapshot::local(root)?, folder.path())?;
    change(&v, json!({"action":"restore","key":v["rows"][0]["key"]}))?;
    assert_eq!(read_conventions(root)?.rules, ["draft"]);
    for text in ["second", "third", "fourth", "fifth", "sixth", "seventh"] {
        add_convention(root, text)?;
    }
    let original = read_conventions(root)?;
    let mut v = editor::open(root, None)?;
    for (action, i) in [
        ("archive", 2),
        ("archive", 6),
        ("restore", 2),
        ("restore", 6),
    ] {
        v = change(&v, json!({"action":action,"key":v["rows"][i]["key"]}))?;
    }
    assert_eq!(original, read_conventions(root)?);
    Ok(())
}

#[test]
fn round_trip_and_conflicts() -> Result<()> {
    let source = tempfile::tempdir()?;
    let dest = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let root = dest.path();
    let original = sample();
    publish(source.path(), &Snapshot::default(), &original, |_| Ok(()))?;
    fs::write(memory_dir(source.path()).join("unknown.txt"), "private")?;
    assert!(export(source.path(), &index_dir(source.path())).is_err());
    let result = export(source.path(), folder.path())?;
    let file = Path::new(result["path"].as_str().unwrap());
    assert!(!fs::read_to_string(file)?.contains("private"));
    let view = preview(root, file)?;
    assert_eq!(view["new"].as_array().unwrap().len(), 4);
    assert!(!index_dir(root).exists());
    // A different spelling of the same directory must keep the preview valid.
    fs::create_dir(root.join("child"))?;
    restore(
        root,
        file,
        folder.path(),
        choices(&root.join("child/.."), file),
    )?;
    assert_eq!(Snapshot::local(root)?.digest()?, original.digest()?);
    assert_eq!(
        restore(root, file, folder.path(), choices(root, file))?["changed"],
        false
    );
    let stale = choices(root, file);
    add_convention(root, "Local rule")?;
    assert!(restore(root, file, folder.path(), stale).is_err());
    let mut changed = original.clone();
    changed.entries[0].summary = "incoming".into();
    let another = save(&changed, folder.path())?;
    assert_eq!(inspect(root, &another)?.0.conflicts.len(), 2);
    assert_eq!(
        restore(root, &another, folder.path(), choices(root, &another))?["changed"],
        false
    );
    let local = Snapshot::local(root)?;
    let mut select = choices(root, &another);
    select.replace.push("entry-0".into());
    let done = restore(root, &another, folder.path(), select)?;
    assert_eq!(Snapshot::local(root)?.entries, changed.entries);
    assert_eq!(local_conventions(root)?, local.conventions);
    let safety = Path::new(done["safety"].as_str().unwrap());
    let mut exact = choices(root, safety);
    exact.exact = true;
    restore(root, safety, folder.path(), exact)?;
    assert!(Snapshot::local(root)? == local);
    Ok(())
}

#[test]
fn interrupted_restore_and_invalid_input() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let root = project_root(dir.path())?;
    let root = root.as_path();
    let snapshot = sample();
    let file = save(&snapshot, folder.path())?;
    let mut before = snapshot.clone();
    before.entries.truncate(1);
    before.entries[0].summary = "local".into();
    publish(root, &Snapshot::default(), &before, |_| Ok(()))?;
    let prior = save(&before, folder.path())?;
    let failure = publish(root, &before, &snapshot, |step| {
        if step == 2 {
            return Err(
                std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 }).into(),
            );
        }
        Ok(())
    });
    assert!(failure.is_err());
    assert!(Snapshot::local(root)? == before);
    // Simulate a killed process with only part of the new files published.
    exports::write_jsonl_public(
        &file_for_kind(&memory_dir(root), "solved_bug")?,
        &snapshot.entries[1..2],
    )?;
    let mut undo = choices(root, &prior);
    undo.exact = true;
    restore(root, &prior, folder.path(), undo)?;
    assert!(Snapshot::local(root)? == before);
    let mut data = Backup::read(&file)?;
    data.entries[0]["id"] = json!("");
    exports::atomic_json(&file.canonicalize()?, &data)?;
    assert!(!inspect(root, &file)?.0.invalid.is_empty());
    assert!(restore(root, &file, folder.path(), choices(root, &file)).is_err());
    assert!(Snapshot::local(root)? == before);
    let broken = file_for_kind(&memory_dir(root), "decision")?;
    fs::write(&broken, "{bad")?;
    assert!(export(root, folder.path()).is_err());
    assert!(preview(root, &prior).is_err());
    assert_eq!(fs::read_to_string(broken)?, "{bad");
    Ok(())
}

#[test]
fn concurrent_writers_keep_every_id() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let root = dir.path();
    add_convention(root, "start")?;
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                record(
                    root,
                    RecordMemoryInput {
                        kind: "decision".into(),
                        title: "same".into(),
                        summary: "test".into(),
                        details: String::new(),
                        anchors: vec![],
                        tags: vec![],
                        agent: String::new(),
                    },
                )
                .unwrap()
            });
        }
        let result = export(root, folder.path()).unwrap();
        let mut invalid = vec![];
        Backup::read(Path::new(result["path"].as_str().unwrap()))
            .unwrap()
            .decode(&mut invalid)
            .unwrap();
        assert!(invalid.is_empty());
    });
    assert_eq!(local_entries(root)?.len(), 6);
    Ok(())
}

#[test]
fn restored_index_refreshes_existing_sessions_and_rolls_back_on_sql_error() -> Result<()> {
    let project = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let root = project.path();
    fs::write(
        root.join("main.py"),
        "def orbitsignal():\n    return True\n",
    )?;
    crate::update(
        root,
        IndexJob {
            cancelled: &AtomicBool::new(false),
            progress: &|_| {},
            rebuild: true,
        },
    )?;
    let mut session = ContextSession::default();
    let query = "orbitsignal";
    let ask = |session: &mut ContextSession| {
        session.build_context_pack(root, query, ContextLevel::L2, 2400, None, &[])
    };
    let explicit = || {
        crate::build_context_pack(
            root,
            query,
            ContextLevel::L2,
            2400,
            Some("example"),
            None,
            &[],
        )
    };
    let mut snapshot = sample();
    let load = |s: &Snapshot| -> Result<()> {
        let file = save(s, folder.path())?;
        let mut selection = choices(root, &file);
        selection.exact = true;
        restore(root, &file, folder.path(), selection)?;
        Ok(())
    };
    load(&snapshot)?;
    assert!(!ask(&mut session)?.memories.is_empty());
    assert!(!explicit()?.memories.is_empty());
    snapshot.entries[0].summary = "changed at same timestamp".into();
    snapshot.conventions.rules = vec!["new rule".into()];
    load(&snapshot)?;
    for pack in [
        ask(&mut session)?,
        explicit()?,
        ask(&mut ContextSession::default())?,
    ] {
        assert!(!pack.repeat_unchanged);
        assert!(pack
            .memories
            .iter()
            .any(|hit| hit.entry == snapshot.entries[0] && !hit.stale_anchors.is_empty()));
        assert!(pack.memories.iter().all(|hit| hit.entry.status == "active"));
        assert_eq!(pack.conventions, snapshot.conventions.rules);
    }
    let db = open_index(root)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM memory_search", [], |row| row
            .get::<_, usize>(0))?,
        2
    );
    // A crash after the last rename leaves identical files but a stale index.
    db.execute_batch("DELETE FROM memory_search")?;
    fs::File::create_new(index_dir(root).join(PENDING))?;
    load(&snapshot)?;
    assert!(!index_dir(root).join(PENDING).exists());
    assert_eq!(
        db.query_row("SELECT count(*) FROM memory_search", [], |r| r
            .get::<_, usize>(0))?,
        2
    );
    db.execute_batch("DROP TABLE memory_search")?;
    let err = load(&sample()).unwrap_err().to_string();
    assert!(
        err.contains("index sync failed") && err.contains("Safety copy"),
        "{err}"
    );
    assert!(Snapshot::local(root)? == snapshot);
    Ok(())
}
