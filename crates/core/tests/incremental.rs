use atlas_core::{
    build_context_pack, changes, context, delta, export_jsonl, format, graph, handoff,
    inspect_flow, install_agent_guide, memory, overview, remove_index_dir, search, semantic,
    source, update, ContextLevel, ContextSession, GraphOptions, IndexJob,
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

fn refresh(root: &Path) -> anyhow::Result<atlas_core::Change> {
    update(
        root,
        IndexJob {
            cancelled: &AtomicBool::new(false),
            rebuild: false,
            progress: &|_| {},
        },
    )
}

#[test]
fn memory_modes_invalidate_repeat_without_changing_code() -> anyhow::Result<()> {
    use memory::mode::configure;
    let temp = tempfile::tempdir()?;
    let root = atlas_core::project_root(temp.path())?;
    fs::write(root.join("demo.py"), "def orbit(): return 1")?;
    refresh(&root)?;
    memory::add_convention(&root, "Keep orbit")?;
    let ask =
        |session| build_context_pack(&root, "orbit", ContextLevel::L2, 1500, session, None, &[]);
    let switch = |mode| {
        let preview = configure(&root, Some(mode), &[], None)?;
        configure(&root, Some(mode), &[], preview["preview"]["token"].as_str())
    };
    let session = Some("mode-test");
    assert_eq!(ask(None)?.conventions, ["Keep orbit"]);
    assert_eq!(ask(session)?.conventions, ["Keep orbit"]);
    assert!(ask(session)?.repeat_unchanged);
    switch("Disabled")?;
    assert!(memory::add_convention(&root, "no").is_err());
    assert!(memory::backup::editor::open(&root, None).is_err());
    for id in [session, None, None] {
        let pack = ask(id)?;
        assert!(!pack.repeat_unchanged && pack.conventions.is_empty() && pack.memories.is_empty());
        assert!(!format::render_context_acf(&pack).contains("Keep orbit"));
    }
    switch("Personal")?;
    assert_eq!(ask(session)?.conventions, ["Keep orbit"]);
    assert!(ask(session)?.repeat_unchanged);
    assert_eq!(ask(None)?.conventions, ["Keep orbit"]);
    Ok(())
}

#[test]
fn memory_modes_share_only_previewed_files() -> anyhow::Result<()> {
    use memory::mode::configure;
    let temp = tempfile::tempdir()?;
    let root = atlas_core::project_root(temp.path())?;
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    memory::add_convention(&root, "Private")?;
    let dir = atlas_core::index_dir(&root);
    let legacy = "# custom\r\n/.codeatlas/\r\n";
    fs::write(root.join(".gitignore"), legacy)?;
    fs::write(dir.join(".gitignore"), "/*\n")?;
    fs::write(dir.join("memory/.gitignore"), "*.jsonl\n")?;
    fs::write(dir.join("memory/unknown.json"), "private")?;
    fs::write(dir.join("config.json"), "{}")?;
    let chosen = ["conventions.json".into()];
    let plan = || configure(&root, Some("Shared"), &chosen, None);
    let stale = plan()?;
    memory::add_convention(&root, "Another")?;
    assert!(configure(
        &root,
        Some("Shared"),
        &chosen,
        stale["preview"]["token"].as_str()
    )
    .is_err());
    let preview = plan()?;
    assert_eq!(preview["counts"]["conventions.json"], 2);
    assert!(preview["preview"]["rules"]
        .as_str()
        .unwrap()
        .contains(".gitignore:2"));
    configure(
        &root,
        Some("Shared"),
        &chosen,
        preview["preview"]["token"].as_str(),
    )?;
    let visible = || {
        git(&[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--",
            ".codeatlas",
        ])
    };
    assert_eq!(visible().trim(), ".codeatlas/memory/conventions.json");
    assert!(fs::read_to_string(root.join(".gitignore"))?.starts_with(legacy));
    let back = configure(&root, Some("Personal"), &[], None)?;
    configure(
        &root,
        Some("Personal"),
        &[],
        back["preview"]["token"].as_str(),
    )?;
    assert!(visible().is_empty());
    assert_eq!(fs::read_to_string(dir.join(".gitignore"))?, "/*\n");
    assert_eq!(memory::read_conventions(&root)?.rules.len(), 2);
    Ok(())
}

#[test]
fn cleanup_preserves_memory_and_refuses_busy_or_unexpected_targets() -> anyhow::Result<()> {
    use atlas_core::cleanup;
    let temp = tempfile::tempdir()?;
    let root = atlas_core::project_root(temp.path())?;
    fs::write(root.join("demo.py"), "def orbit(): return 1")?;
    refresh(&root)?;
    let dir = atlas_core::index_dir(&root);
    memory::add_convention(&root, "Keep orbit")?;
    let ask = || {
        build_context_pack(
            &root,
            "orbit",
            ContextLevel::L2,
            1500,
            Some("cleanup-test"),
            None,
            &[],
        )
    };
    assert!(!ask()?.repeat_unchanged);
    assert!(ask()?.repeat_unchanged);
    let preserved = [
        "config.json",
        ".gitignore",
        "memory/conventions.json",
        "unknown.txt",
    ];
    fs::write(dir.join("unknown.txt"), "personal")?;
    let content = preserved.map(|name| fs::read(dir.join(name)).unwrap());
    let preview = cleanup::preview(&root)?;
    assert!(cleanup::clear(&root, "stale").is_err());
    let writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join("writer.lock"))?;
    fs4::fs_std::FileExt::lock_exclusive(&writer)?;
    assert!(cleanup::clear(&root, &preview.token).is_err());
    drop(writer);
    let db = rusqlite::Connection::open(dir.join("index.db"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    assert!(remove_index_dir(&root).is_err());
    db.execute_batch("ROLLBACK")?;
    drop(db);
    let foreign = dir.join("index.db-journal");
    fs::create_dir(&foreign)?;
    assert!(remove_index_dir(&root).is_err());
    fs::remove_dir(&foreign)?;
    fs::write(&foreign, b"private data")?;
    assert!(remove_index_dir(&root).is_err());
    assert_eq!(fs::read(&foreign)?, b"private data");
    fs::remove_file(&foreign)?;
    let path = dir.join("index.db");
    let old = path.metadata()?.permissions();
    let mut ro = old.clone();
    ro.set_readonly(true);
    fs::set_permissions(&path, ro)?;
    let result = remove_index_dir(&root);
    fs::set_permissions(&path, old)?;
    assert!(result.is_err());
    assert!(remove_index_dir(&root)?);
    assert!(!remove_index_dir(&root)?);
    for (name, data) in preserved.into_iter().zip(content) {
        assert_eq!(fs::read(dir.join(name))?, data);
    }
    fs::write(root.join("demo.py"), "def orbit(): return 2")?;
    refresh(&root)?;
    let rebuilt = ask()?;
    assert!(!rebuilt.repeat_unchanged);
    assert_eq!(rebuilt.conventions, ["Keep orbit"]);
    assert!(ask()?.repeat_unchanged);
    assert_eq!(memory::read_conventions(&root)?.rules, ["Keep orbit"]);
    assert!(!search(&root, "orbit", 4)?.is_empty());
    Ok(())
}

#[test]
fn cleanup_blocks_other_process_reader() -> anyhow::Result<()> {
    use std::io::{BufRead, Read, Write};
    use std::process::{Command, Stdio};
    const CHILD: &str = "ATLAS_TEST_CLEANUP_READER";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.execute_batch("BEGIN; SELECT * FROM revisions;")?;
        println!("reader ready");
        std::io::stdout().flush()?;
        std::io::stdin().read_exact(&mut [0u8])?;
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("demo.py"), "def demo(): return 1")?;
    refresh(root)?;
    let db = atlas_core::index_dir(root).join("index.db");
    let mut child = Command::new(std::env::current_exe()?)
        .env(CHILD, &db)
        .args([
            "--exact",
            "cleanup_blocks_other_process_reader",
            "--nocapture",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().contains("reader ready")));
    let result = remove_index_dir(root);
    child.stdin.take().unwrap().write_all(b"x")?;
    assert!(child.wait()?.success());
    assert!(result.is_err() && db.is_file());
    assert!(remove_index_dir(root)?);
    assert!(!remove_index_dir(root)?);
    Ok(())
}

#[test]
fn cleanup_full_requires_current_preview_and_verified_external_memory() -> anyhow::Result<()> {
    use atlas_core::cleanup;
    let source = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let dest = tempfile::tempdir()?;
    let root = atlas_core::project_root(source.path())?;
    fs::write(root.join("demo.py"), "def orbit(): return 1")?;
    refresh(&root)?;
    let dir = atlas_core::index_dir(&root);
    fs::write(dir.join("memory/notes.txt"), "keep")?;
    memory::add_convention(&root, "Rule")?;
    let old = cleanup::full_preview(&root)?;
    memory::add_convention(&root, "Other")?;
    assert!(cleanup::delete_data(&root, &old.token, folder.path()).is_err());
    let plan = cleanup::full_preview(&root)?;
    assert_eq!(plan.counts.unwrap()["conventions"], 2);
    assert!(cleanup::delete_data(&root, &plan.token, &dir).is_err());
    assert!(dir.join("index.db").exists());
    let file = cleanup::delete_data(&root, &plan.token, folder.path())?;
    assert!(!dir.join("index.db").exists());
    assert!(!dir.join("config.json").exists());
    assert!(dir.join(".gitignore").exists());
    assert_eq!(fs::read_to_string(dir.join("memory/notes.txt"))?, "keep");
    let p = memory::backup::preview(dest.path(), &file)?;
    let choices =
        serde_json::from_value(serde_json::json!({"token":p["token"],"replace":[],"exact":true}))?;
    memory::backup::restore(dest.path(), &file, folder.path(), choices)?;
    assert_eq!(
        memory::read_conventions(dest.path())?.rules,
        ["Rule", "Other"]
    );
    fs::write(dir.join("memory/decisions.jsonl"), "bad data")?;
    assert!(cleanup::full_preview(&root).is_err());
    Ok(())
}

#[test]
fn updates_only_changed_files_and_preserves_last_snapshot_on_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("login.py"),
        "def check_login(user):\n    return user\n",
    )
    .unwrap();
    fs::write(
        root.join("booking.py"),
        "def change_booking_status():\n    return 'ready'\n",
    )
    .unwrap();
    let first = refresh(root).unwrap();
    assert_eq!((first.revision, first.parsed), (1, 2));
    assert!(root.join(".codeatlas/.gitignore").is_file());
    assert!(search(root, "check_login", 4)
        .unwrap()
        .iter()
        .any(|item| item.node.name == "check_login"));

    let indexed = search(root, "check_login", 4).unwrap();
    let id = indexed
        .iter()
        .find(|item| item.node.name == "check_login")
        .unwrap()
        .node
        .id
        .clone();

    fs::write(
        root.join("login.py"),
        "\n\ndef check_login(user):\n    return bool(user)\n",
    )
    .unwrap();
    assert!(source(root, "login.py", None, None).unwrap().stale);
    let cancelled = AtomicBool::new(false);
    let failed = update(
        root,
        IndexJob {
            cancelled: &cancelled,
            rebuild: false,
            progress: &|progress| {
                if progress.message == "Resolving project relationships" {
                    cancelled.store(true, Ordering::Release);
                }
            },
        },
    );
    assert!(failed.is_err());
    assert_eq!(overview(root).unwrap().revision, 1);

    let changed = refresh(root).unwrap();
    assert_eq!(
        (changed.revision, changed.parsed, changed.modified),
        (2, 1, 1)
    );
    assert!(search(root, "check_login", 4)
        .unwrap()
        .iter()
        .any(|hit| hit.node.id == id));
    assert!(!source(root, "login.py", None, None).unwrap().stale);
    assert_eq!(refresh(root).unwrap().parsed, 0);

    fs::remove_file(root.join("booking.py")).unwrap();
    assert_eq!(refresh(root).unwrap().removed, 1);
    assert!(search(root, "change_booking_status", 4).unwrap().is_empty());
    assert_eq!(changes(root, 10).unwrap().len(), 3);

    // Explicit JSONL export works on demand without slowing down every file save
    export_jsonl(root).unwrap();
    assert!(root.join(".codeatlas/graphs/impact.jsonl").is_file());
    assert_eq!(
        graph(
            root,
            GraphOptions {
                kind: "files".into(),
                ..GraphOptions::default()
            }
        )
        .unwrap()
        .nodes
        .len(),
        1
    );

    assert!(remove_index_dir(root).unwrap());
    assert!(!root.join(".codeatlas/index.db").exists());
    assert!(root.join(".codeatlas/config.json").exists());
}

#[test]
fn exclusion_redaction_and_explicit_guide_install() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "local/\n").unwrap();
    fs::create_dir(root.join("local")).unwrap();
    fs::write(root.join("local/ignore.py"), "secret_search_term\n").unwrap();
    fs::write(root.join(".env.development"), "hidden_secret_from_env").unwrap();
    fs::write(
        root.join("app.py"),
        "password = 'never_index_aa5ac'\ndef run(): return 1\n",
    )
    .unwrap();
    fs::write(
        root.join("AGENTS.md"),
        "# Existing instructions\r\n<!-- codeatlas:begin -->\r\nBatch graph lookups for every query.\r\n<!-- codeatlas:end -->\r\n# Local checks\r\n",
    ).unwrap();
    refresh(root).unwrap();
    assert!(!source(root, "app.py", None, None)
        .unwrap()
        .text
        .contains("never_index_aa5ac"));
    assert!(source(root, ".env.development", None, None).is_err());
    assert!(source(root, "local/ignore.py", None, None).is_err());
    assert!(source(root, "../app.py", None, None).is_err());
    assert!(search(root, "never_index_aa5ac", 4).unwrap().is_empty());
    assert!(install_agent_guide(root, "agents").unwrap().updated);
    assert!(!install_agent_guide(root, "agents").unwrap().updated);
    let guide = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(guide.starts_with("# Existing instructions\r\n"));
    assert!(guide.contains("Read the relevant L2"));
    assert!(!guide.contains("Batch graph lookups"));
    assert!(guide.ends_with("\r\n# Local checks\r\n"));
    assert_eq!(guide.matches("<!-- codeatlas:begin -->").count(), 1);
}

#[test]
fn readers_keep_the_previous_revision_during_publish() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.py"), "import b\n\ndef a(): return True\n").unwrap();
    fs::write(root.join("b.py"), "import a\n\ndef b(): return False\n").unwrap();
    refresh(root).unwrap();
    let prior = overview(root).unwrap();
    assert_eq!(prior.dependency_cycles, vec![vec!["a.py", "b.py"]]);
    fs::write(root.join("b.py"), "def current(): return True\n").unwrap();

    let (writing, wait_for_writer) = std::sync::mpsc::sync_channel(0);
    let (resume, wait_for_reader) = std::sync::mpsc::sync_channel(0);
    std::thread::scope(|tasks| {
        let writer = tasks.spawn(move || {
            update(
                root,
                IndexJob {
                    cancelled: &AtomicBool::new(false),
                    rebuild: false,
                    progress: &|progress| {
                        if progress.message == "Resolving project relationships" {
                            writing.send(()).unwrap();
                            wait_for_reader.recv().unwrap();
                        }
                    },
                },
            )
            .unwrap()
        });
        wait_for_writer
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let during = overview(root);
        resume.send(()).unwrap();
        assert_eq!(during.unwrap().revision, prior.revision);
        assert_eq!(writer.join().unwrap().parsed, 1);
    });
    assert!(overview(root).unwrap().dependency_cycles.is_empty());
}

#[test]
fn stable_symbol_vectors_match_after_incremental_updates() -> anyhow::Result<()> {
    if !semantic::is_semantic_available() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let file = root.join("billing.py");
    fs::write(&file, "def charge(amount): return amount\n")?;
    refresh(root)?;
    let mut cfg = atlas_core::Config::read(root)?;
    assert!(!cfg.stable_symbol_vectors);
    cfg.stable_symbol_vectors = true;
    cfg.write(root)?;
    assert!(refresh(root)?.embedded_symbols > 0);
    assert_eq!(refresh(root)?.embedded_symbols, 0);
    fs::write(&file,"def charge(amount): return amount\ndef apply_discount(amount, percent): return amount * percent\n")?;
    let updated = refresh(root)?;
    let vectors = |root: &Path| -> anyhow::Result<Vec<(String, Vec<u8>)>> {
        let db = rusqlite::Connection::open(root.join(".codeatlas/index.db"))?;
        let mut stmt=db.prepare("SELECT node_id,vector FROM symbol_vectors WHERE card_hash LIKE 'single:%' ORDER BY node_id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let incremental = vectors(root)?;
    assert!(updated.embedded_symbols > 0 && updated.embedded_symbols < incremental.len());
    let cold = tempfile::tempdir()?;
    fs::copy(file, cold.path().join("billing.py"))?;
    fs::create_dir(cold.path().join(".codeatlas"))?;
    cfg.write(cold.path())?;
    refresh(cold.path())?;
    assert_eq!(incremental, vectors(cold.path())?);
    cfg.stable_symbol_vectors = false;
    cfg.write(root)?;
    assert_eq!(refresh(root)?.embedded_symbols, incremental.len());
    assert!(vectors(root)?.is_empty());
    Ok(())
}

#[test]
fn semantic_search_memory_staleness_delta_flow_and_handoff_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src/auth")).unwrap();
    fs::create_dir_all(root.join("src/billing")).unwrap();
    fs::write(
        root.join("src/auth/session.py"),
        "\"\"\"Handles JWT session lifecycle and automatic refresh.\"\"\"\ndef refresh_access_token(refresh_token: str) -> str:\n    \"\"\"Reissues expired user session token or logs out on invalid token.\"\"\"\n    return validate_jwt_expiry(refresh_token)\n\ndef validate_jwt_expiry(token: str) -> str:\n    return token\n",
    )
    .unwrap();
    fs::write(
        root.join("src/billing/invoice.py"),
        "def calculate_vat_tax(amount: float) -> float:\n    return amount * 0.2\n",
    )
    .unwrap();

    let first = refresh(root).unwrap();
    assert_eq!(first.revision, 1);

    // 1. Multilingual Russian symptom -> English symbol semantic retrieval
    if semantic::is_semantic_available() {
        assert!(first.embedded_symbols >= 3);
        let ctx = context(
            root,
            "почему пользователь вылетает из аккаунта при истечении сессии",
            900,
        )
        .unwrap();
        assert!(
            ctx.hits
                .iter()
                .any(|h| h.node.span.path == "src/auth/session.py"),
            "Expected semantic search to locate src/auth/session.py, got: {:?}",
            ctx.hits
        );
        assert!(
            ctx.estimated_tokens < 450,
            "ACF must stay compact: {} tokens",
            ctx.estimated_tokens
        );
    }

    // 2. Feature Flow Slicer
    let (_, flow_slice) = inspect_flow(root, "refresh_access_token", 3, 20).unwrap();
    assert!(flow_slice
        .forward_steps
        .iter()
        .any(|step| step.to_node.name == "validate_jwt_expiry"));

    // 3. Persistent Project Memory + Anchor Staleness Detection
    memory::record(
        root,
        memory::RecordMemoryInput {
            kind: "solved_bug".into(),
            title: "Random logout on parallel requests".into(),
            summary: "Added mutex lock around refresh_access_token".into(),
            details: String::new(),
            anchors: vec!["refresh_access_token".into()],
            tags: vec!["auth".into()],
            agent: "codex".into(),
        },
    )
    .unwrap();

    // Session watermark starts unverified for unknown session
    let unverified = delta::compute_delta(root, None, Some("ag-worker-1")).unwrap();
    assert!(!unverified.session_verified);

    // Register session watermark via L2 context pack
    let pack = build_context_pack(
        root,
        "refresh_access_token",
        ContextLevel::L2,
        1000,
        Some("ag-worker-1"),
        None,
        &[],
    )
    .unwrap();
    let acf = format::render_context_acf(&pack);
    assert!(acf.contains("[memory]"));
    assert!(acf.contains("fresh"));

    // Create Handoff Task T-001 and verify file lock conflict detection
    let task = handoff::create_task(
        root,
        handoff::CreateTaskInput {
            title: "Add user_id param to refresh_access_token".into(),
            role: "backend".into(),
            goal: "Require explicit user_id during token rotation".into(),
            constraints: vec!["Preserve return type".into()],
            scope_paths: vec!["src/auth".into()],
            depends_on: Vec::new(),
            created_by: "codex".into(),
            max_tokens: 900,
        },
    )
    .unwrap();
    assert_eq!(task.id, "T-001");
    let (_, _, no_conflict) =
        handoff::claim_or_get_task(root, "T-001", Some("antigravity-1"), true).unwrap();
    assert!(no_conflict.is_empty());

    // Modify signature of `refresh_access_token` and add a new helper
    fs::write(
        root.join("src/auth/session.py"),
        "def refresh_access_token(refresh_token: str, user_id: int) -> str:\n    return validate_jwt_expiry(refresh_token)\n\ndef validate_jwt_expiry(token: str) -> str:\n    return token\n\ndef revoke_all_sessions(user_id: int) -> None:\n    pass\n",
    )
    .unwrap();

    let done = handoff::complete_task(
        root,
        "T-001",
        "Added user_id parameter and revoke_all_sessions",
        None,
    )
    .unwrap();
    assert_eq!(done["completed_revision"].as_u64(), Some(2));

    // Verified session `ag-worker-1` now receives exact AST symbol delta (rev 1 -> 2)!
    let d = delta::compute_delta(root, None, Some("ag-worker-1")).unwrap();
    assert!(d.session_verified);
    assert!(!d.up_to_date);
    assert!(d
        .signatures_changed
        .iter()
        .any(|s| s.contains("refresh_access_token")));
    assert!(d
        .symbols_added
        .iter()
        .any(|s| s.contains("revoke_all_sessions")));

    // Earlier memory entry anchored to `refresh_access_token` is now automatically flagged stale!
    let pack_after = build_context_pack(
        root,
        "refresh_access_token",
        ContextLevel::L2,
        1000,
        None,
        None,
        &[],
    )
    .unwrap();
    let acf_after = format::render_context_acf(&pack_after);
    assert!(
        acf_after.contains("!verify:signature_changed"),
        "Expected stale anchor warning in ACF:\n{acf_after}"
    );
}

#[test]
fn v030_strict_budget_cache_freshness_chain_test_slot_and_session_dedup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src/api")).unwrap();
    fs::create_dir_all(root.join("src/booking")).unwrap();
    fs::create_dir_all(root.join("e2e")).unwrap();

    fs::write(
        root.join("src/api/route.ts"),
        "import { changeStatus } from '../booking/transitions';\nexport async function POST(id: string, reason: string) {\n  return changeStatus(id, reason);\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/booking/transitions.ts"),
        "export async function changeStatus(id: string, reason: string) {\n  if (!reason) throw new Error('reason required');\n  return commitStatus(id, reason);\n}\n\nexport async function commitStatus(id: string, reason: string) {\n  return { id, status: 'CANCELLED', reason };\n}\n",
    )
    .unwrap();
    // File-scope test callback (like Vitest / Playwright `test(...)`)
    fs::write(
        root.join("src/booking/booking.int.test.ts"),
        "import { changeStatus } from './transitions';\n\n// integration suite\nconst res = changeStatus('b1', 'client cancelled');\n",
    )
    .unwrap();

    let cancelled = AtomicBool::new(false);
    update(
        root,
        IndexJob {
            rebuild: true,
            cancelled: &cancelled,
            progress: &|_| {},
        },
    )
    .unwrap();

    // Seed conventions + memories to stress tight budgets
    fs::create_dir_all(root.join(".codeatlas/memory")).unwrap();
    fs::write(
        root.join(".codeatlas/memory/conventions.json"),
        r#"{"rules":["Always require cancellation reason","Use optimistic locking in transactions","Record audit log on status mutation","Never leak staff PII"]}"#,
    )
    .unwrap();
    memory::record(
        root,
        memory::RecordMemoryInput {
            kind: "decision".into(),
            title: "Cancellation guard".into(),
            summary: "Reject empty or whitespace-only cancellation reasons in changeStatus before calling commitStatus.".into(),
            details: String::new(),
            anchors: vec!["changeStatus".into()],
            tags: vec![],
            agent: "test".into(),
        },
    )
    .unwrap();

    // 1. Strict budget = 120 tokens with 0 matches AND with matches!
    let zero_pack = build_context_pack(
        root,
        "zzzz_unmatched_query_99999",
        ContextLevel::L2,
        120,
        None,
        None,
        &[],
    )
    .unwrap();
    let zero_acf = format::render_context_acf(&zero_pack);
    assert!(
        atlas_core::count_tokens(&zero_acf) <= 120,
        "0-match ACF exceeded 120 tokens ({}):\n{zero_acf}",
        atlas_core::count_tokens(&zero_acf)
    );

    let tight_pack =
        build_context_pack(root, "changeStatus", ContextLevel::L2, 120, None, None, &[]).unwrap();
    let tight_acf = format::render_context_acf(&tight_pack);
    assert!(
        atlas_core::count_tokens(&tight_acf) <= 120 && tight_acf.contains("transitions.ts"),
        "Tight-budget ACF exceeded 120 tokens ({}) or lost coordinates:\n{tight_acf}",
        atlas_core::count_tokens(&tight_acf)
    );

    // 2. Evidence [chain] + file-scope Vitest test line in first response + cache freshness (`stale=1`)
    let flow_pack = build_context_pack(
        root,
        "src/booking/transitions.ts:changeStatus",
        ContextLevel::L2,
        1200,
        None,
        None,
        &[],
    )
    .unwrap();
    assert!(!flow_pack.stale);
    let flow_acf = format::render_context_acf(&flow_pack);
    assert!(
        flow_acf.contains("[chain]")
            && flow_acf.contains("POST")
            && flow_acf.contains("commitStatus")
            && flow_acf.contains(":4 booking.int.test.ts"),
        "Expected full [chain] + exact file-scope test line 4 in:\n{flow_acf}"
    );

    // Edit file on disk WITHOUT re-indexing -> cached query MUST now report `stale = true` (`stale=1`)!
    let orig_ts = fs::read_to_string(root.join("src/booking/transitions.ts")).unwrap();
    fs::write(
        root.join("src/booking/transitions.ts"),
        format!("{orig_ts}\n// unindexed edit\n"),
    )
    .unwrap();
    let cached_after_edit = build_context_pack(
        root,
        "src/booking/transitions.ts:changeStatus",
        ContextLevel::L2,
        1200,
        None,
        None,
        &[],
    )
    .unwrap();
    assert!(
        cached_after_edit.stale,
        "Cache hit returned stale=false after disk edit!"
    );
    fs::write(root.join("src/booking/transitions.ts"), orig_ts).unwrap();

    // 3. Session deduplication (`repeat=1` with coordinates + `[seen]` compression on follow-up)
    let s1 = build_context_pack(
        root,
        "src/booking/transitions.ts:changeStatus",
        ContextLevel::L2,
        1200,
        Some("sess-v030"),
        None,
        &[],
    )
    .unwrap();
    let s1_rep = build_context_pack(
        root,
        "src/booking/transitions.ts:changeStatus",
        ContextLevel::L2,
        1200,
        Some("sess-v030"),
        None,
        &[],
    )
    .unwrap();
    let s1_rep_acf = format::render_context_acf(&s1_rep);
    assert!(
        s1_rep.repeat_unchanged
            && s1_rep.used_tokens < s1.used_tokens / 3
            && s1_rep_acf.contains("transitions.ts:1-")
            && s1_rep_acf.contains("booking.int.test.ts:"),
        "Repeat session response should be compact and preserve coordinates:\n{s1_rep_acf}"
    );

    let s2_follow = build_context_pack(
        root,
        "src/booking/transitions.ts:commitStatus",
        ContextLevel::L2,
        1200,
        Some("sess-v030"),
        None,
        &[],
    )
    .unwrap();
    let s2_acf = format::render_context_acf(&s2_follow);
    assert!(
        s2_acf.contains("[seen]"),
        "Follow-up query should compress already-seen collaborator with [seen]:\n{s2_acf}"
    );
}

#[test]
fn context_scope_applies_to_exact_targets_graph_and_small_repo_maps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("inside")).unwrap();
    fs::create_dir_all(root.join("outside/inside")).unwrap();
    fs::write(
        root.join("inside/service.py"),
        "from outside.storage import persist_status\n\ndef apply_status():\n    return persist_status()\n",
    )
    .unwrap();
    fs::write(
        root.join("outside/storage.py"),
        "def persist_status():\n    return True\n",
    )
    .unwrap();
    fs::write(
        root.join("outside/inside/other.py"),
        "def other_status():\n    return False\n",
    )
    .unwrap();
    refresh(root).unwrap();

    let scope = ["./inside/**".to_string()];
    let unscoped = build_context_pack(
        root,
        "inside/service.py:apply_status",
        ContextLevel::L2,
        1200,
        None,
        None,
        &[],
    )
    .unwrap();
    assert!(format::render_context_acf(&unscoped).contains("outside/storage.py"));
    for query in [
        "inside/service.py:apply_status",
        "outside/storage.py:persist_status",
        "",
    ] {
        let pack =
            build_context_pack(root, query, ContextLevel::L2, 1200, None, None, &scope).unwrap();
        let acf = format::render_context_acf(&pack);
        assert!(
            !acf.contains("outside/"),
            "Unexpected out-of-scope reference in {acf}"
        );
        if query.is_empty() || query.starts_with("inside/") {
            assert!(
                acf.contains("inside/service.py"),
                "Missing in-scope result in {acf}"
            );
        } else {
            assert!(
                pack.items.is_empty(),
                "Out-of-scope exact target must not suggest a different file"
            );
        }
    }
}

#[test]
fn session_detail_upgrade_and_chain_only_disk_edit_force_fresh_context() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (file, code) in [
        ("service.py", "from storage import persist_status\n\ndef apply_status():\n    return persist_status()\n"),
        ("storage.py", "from db import finalize_status\n\ndef persist_status():\n    return finalize_status()\n"),
        ("db.py", "def finalize_status():\n    return True\n"),
    ] {
        fs::write(root.join(file), code).unwrap();
    }
    refresh(root).unwrap();

    let query = "service.py:apply_status";
    let session = Some("trace");
    let shallow =
        build_context_pack(root, query, ContextLevel::L1, 1200, session, None, &[]).unwrap();
    assert!(shallow.items.iter().all(|i| i.code_slice.is_none()));
    let detailed =
        build_context_pack(root, query, ContextLevel::L3, 2800, session, None, &[]).unwrap();
    assert!(detailed.items[0]
        .code_slice
        .as_deref()
        .unwrap()
        .contains("return persist_status()"));
    assert!(detailed
        .items
        .iter()
        .skip(1)
        .all(|item| item.code_slice.is_none()));
    assert!(detailed.chain_files.iter().any(|(path, _)| path == "db.py"));
    assert!(detailed
        .items
        .iter()
        .all(|item| item.node.span.path != "db.py"));
    let repeated =
        build_context_pack(root, query, ContextLevel::L3, 2800, session, None, &[]).unwrap();
    assert!(repeated.repeat_unchanged);
    let larger_budget =
        build_context_pack(root, query, ContextLevel::L3, 3000, session, None, &[]).unwrap();
    assert!(!larger_budget.repeat_unchanged && larger_budget.items[0].code_slice.is_some());

    fs::write(
        root.join("db.py"),
        "\n\ndef finalize_status():\n    return False\n",
    )
    .unwrap();
    let edited =
        build_context_pack(root, query, ContextLevel::L3, 3000, session, None, &[]).unwrap();
    assert!(!edited.repeat_unchanged && edited.stale && edited.stale_files.contains("db.py"));

    let map_session = Some("map");
    let map = build_context_pack(root, "", ContextLevel::L0, 450, map_session, None, &[]).unwrap();
    let repeated_map =
        build_context_pack(root, "", ContextLevel::L0, 450, map_session, None, &[]).unwrap();
    assert!(repeated_map.used_tokens <= map.used_tokens);
}

#[test]
fn context_puts_runtime_before_verification_and_anchors_flow_to_that_result() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (file, code) in [
        ("core/cache.py", "from core.disk import read_disk\n\ndef refresh_cache(path):\n    \"\"\"Check disk freshness before repeating a cached session.\"\"\"\n    return read_disk(path)\n"),
        ("core/disk.py", "def read_disk(path):\n    return path.read_bytes()\n"),
        ("api.py", "from core.cache import refresh_cache\n\ndef handle(path):\n    return refresh_cache(path)\n"),
        ("scripts/eval_cache.py", "from core.cache import refresh_cache\n\ndef benchmark(path):\n    \"\"\"Search cache session repeat freshness chain disk tests.\"\"\"\n    return refresh_cache(path)\n"),
        ("tests/cache_test.py", "from core.cache import refresh_cache\n\ndef test_cache_session_repeat_freshness(path):\n    \"\"\"Search cache session repeat freshness chain disk tests.\"\"\"\n    assert refresh_cache(path)\n"),
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), code).unwrap();
    }
    refresh(root).unwrap();

    let query = "search cache session repeat freshness chain disk tests";
    let mixed = build_context_pack(root, query, ContextLevel::L2, 1200, None, None, &[]).unwrap();
    let acf = format::render_context_acf(&mixed);
    assert_eq!(mixed.items[0].node.span.path, "core/cache.py", "{acf}");
    assert!(
        acf.contains("tests/cache_test.py") && !acf.contains("scripts/eval_cache.py"),
        "{acf}"
    );
    assert_eq!(mixed.chain.len(), 2, "{acf}");
    assert!(
        mixed.chain[0].contains("handle") && mixed.chain[0].contains("read_disk"),
        "{acf}"
    );
    assert!(
        mixed.chain[1].starts_with("~ test tests/cache_test.py:"),
        "{acf}"
    );
    assert_eq!(
        acf.matches("test_cache_session_repeat_freshness").count(),
        1,
        "{acf}"
    );
    assert!(mixed.items[0].relations.is_empty(), "{acf}");
    assert!(acf.contains("[read]"), "{acf}");
    assert!((1..=4).contains(&mixed.read_spans.len()));
    assert!(mixed
        .read_spans
        .iter()
        .all(|span| span.end_line - span.start_line < 25));

    let mut automatic = ContextSession::default();
    let first = automatic
        .build_context_pack(root, query, ContextLevel::L2, 1200, None, &[])
        .unwrap();
    assert_eq!(first.chain, mixed.chain);
    let repeat = automatic
        .build_context_pack(root, query, ContextLevel::L2, 1200, None, &[])
        .unwrap();
    assert!(repeat.repeat_unchanged);
    assert!(repeat
        .repeat_spans
        .iter()
        .any(|span| span.starts_with("tests/cache_test.py:")));

    let scoped = build_context_pack(
        root,
        query,
        ContextLevel::L2,
        1200,
        None,
        None,
        &["core/cache.py".into()],
    )
    .unwrap();
    assert_eq!(scoped.items[0].node.span.path, "core/cache.py");
    assert!(scoped.chain.is_empty() && scoped.items[0].relations.is_empty());
    assert!(scoped
        .read_spans
        .iter()
        .all(|span| span.path == "core/cache.py"));

    for max_tokens in [0, 60, 120, 200] {
        let tight =
            build_context_pack(root, query, ContextLevel::L2, max_tokens, None, None, &[]).unwrap();
        assert!(tight.used_tokens <= max_tokens);
        let text = format::render_context_acf(&tight);
        if max_tokens == 0 {
            assert!(text.is_empty());
        } else {
            assert!(text.contains("core/cache.py"), "{max_tokens}: {text}");
        }
    }

    let flow = build_context_pack(
        root,
        "core/cache.py:refresh_cache",
        ContextLevel::L2,
        1200,
        None,
        None,
        &[],
    )
    .unwrap();
    let chain = flow.chain.join("\n");
    assert!(
        chain.contains("refresh_cache") && chain.contains("read_disk"),
        "{chain}"
    );
    assert!(!chain.contains("benchmark"), "{chain}");

    let tests = build_context_pack(
        root,
        "tests for cache session freshness",
        ContextLevel::L1,
        750,
        None,
        None,
        &[],
    )
    .unwrap();
    assert_eq!(tests.items[0].node.span.path, "tests/cache_test.py");
}

#[test]
fn prisma_upgrade_recovers_mutations_with_line_evidence_and_lexical_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (path, source) in [
        ("db.ts", "export const prisma = new PrismaClient();\n"),
        ("schema.prisma", "model Ticket {\n  id Int @id\n  status String\n}\nmodel Audit {\n  id Int @id\n}\n"),
        ("route.ts", "import { cancelTicketByLink } from './service';\nexport function POST() {\n  return cancelTicketByLink();\n}\n"),
        ("service.ts", "import type { Prisma } from '@prisma/client';\nimport { prisma } from './db';\nexport function cancelTicketByLink() {\n  readTicket();\n  return commitStatus();\n}\nfunction readTicket() {\n  return prisma.ticket.findFirst();\n}\nfunction commitStatus() {\n  return prisma.$transaction(async transaction => {\n    await applyStatus(transaction);\n    return transaction.audit.create({ data: {} });\n  });\n}\nfunction applyStatus(connection: Prisma.TransactionClient) {\n  return connection.ticket.updateMany({ data: { status: 'CANCELLED' } });\n}\nfunction mock(connection: Fake) {\n  return connection.ticket.updateMany({ data: {} });\n}\nfunction shadow(prisma: Fake) {\n  return prisma.$transaction(tx => tx.ticket.deleteMany());\n}\n"),
        ("ticket.test.ts", "import { cancelTicketByLink } from './service';\nit('cancellation persists status', async () => {\n  expect(await cancelTicketByLink()).toEqual('CANCELLED');\n});\n"),
        ("unrelated.py", "def unrelated():\n    return 1\n"),
    ] {
        fs::write(root.join(path), source).unwrap();
    }
    let first = refresh(root).unwrap();
    let db = rusqlite::Connection::open(root.join(".codeatlas/index.db")).unwrap();
    db.execute(
        "UPDATE revisions SET data=json_remove(data,'$.analyzer_version')",
        [],
    )
    .unwrap();
    db.execute("UPDATE edges SET data=json_remove(data,'$.operation')", [])
        .unwrap();
    drop(db);

    let query = "cancelTicketByLink cancellation ticket status database tests";
    let old = build_context_pack(root, query, ContextLevel::L2, 1250, None, None, &[]).unwrap();
    assert_eq!(old.missing_evidence.as_deref(), Some("write"));
    let changed = refresh(root).unwrap();
    assert_eq!(
        (changed.revision, changed.parsed, changed.modified),
        (first.revision + 1, 4, 0)
    );
    assert_eq!(refresh(root).unwrap().revision, changed.revision);
    let db = rusqlite::Connection::open(root.join(".codeatlas/index.db")).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
            .unwrap(),
        2
    );
    let mut stmt = db
        .prepare(
            "SELECT start_line, json_extract(data,'$.operation') FROM edges
         WHERE kind='database' AND evidence_path='service.ts' ORDER BY start_line",
        )
        .unwrap();
    let effects = stmt
        .query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        effects,
        [
            (8, "read".into()),
            (13, "write".into()),
            (17, "write".into())
        ]
    );

    let pack = build_context_pack(root, query, ContextLevel::L2, 1250, None, None, &[]).unwrap();
    let acf = format::render_context_acf(&pack);
    assert!(
        acf.contains("POST") && acf.contains("?inferred write"),
        "{acf}"
    );
    assert!(
        acf.contains("cancellation persists status") && pack.missing_evidence.is_none(),
        "{acf}"
    );
    assert!(
        pack.read_spans.iter().any(
            |span| span.path == "service.ts" && (span.start_line..=span.end_line).contains(&17)
        ),
        "{acf}"
    );
    let scoped = build_context_pack(
        root,
        query,
        ContextLevel::L2,
        1250,
        None,
        None,
        &["service.ts".into()],
    )
    .unwrap();
    assert!(scoped
        .read_spans
        .iter()
        .all(|span| span.path == "service.ts"));
    assert!(!format::render_context_acf(&scoped).contains("schema.prisma"));
    assert_eq!(scoped.missing_evidence.as_deref(), Some("write"));
}

#[test]
fn ranking_finds_window_action_across_text_chunks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let arm="        WindowAction::Closing { .. } => {\n            persist_layout();\n            window.hide();\n        }";
    let source = format!(
        "fn dispatch_event() {{\n{}    match action {{\n{arm}\n        _ => {{}}\n    }}\n}}",
        "    prepare();\n".repeat(29)
    );
    fs::write(root.join("viewer.rs"), &source)?;
    fs::write(
        root.join("dialog.ts"),
        "export function close() { dialog.dismiss(); }",
    )?;
    fs::write(
        root.join("storage.py"),
        "def close():\n    stream.close()\n",
    )?;
    refresh(root)?;
    for query in [
        "где окно скрывается при закрытии",
        "hide the window on close",
    ] {
        let pack = build_context_pack(root, query, ContextLevel::L2, 1200, None, None, &[])?;
        assert_eq!(
            pack.items[0].node.name,
            "dispatch_event",
            "{query} {}",
            format::render_context_acf(&pack)
        );
        let read = &pack.read_spans[0];
        assert_eq!(read.path, "viewer.rs");
        assert_eq!(
            source
                .lines()
                .take(read.end_line as usize)
                .skip(read.start_line as usize - 1)
                .collect::<Vec<_>>()
                .join("\n"),
            arm
        );
    }
    for q in [
        "close modal without hiding window",
        "не скрывать окно при закрытии",
        "close",
    ] {
        assert!(search(root, q, 10)?
            .iter()
            .all(|hit| !hit.reason.contains("event")));
    }
    for path in ["dialog.ts", "storage.py"] {
        let pack = build_context_pack(
            root,
            &format!("{path}:close"),
            ContextLevel::L2,
            1200,
            None,
            None,
            &[],
        )?;
        assert_eq!(pack.items[0].node.span.path, path);
    }
    Ok(())
}

#[test]
fn event_budget_keeps_the_complete_arm_without_sibling_handlers() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let arm="        Event::PacketReady { id } => {\n            if valid(id) {\n                deliver(id);\n            }\n        },";
    let source = format!(
        "fn main() {{\n{}    match event {{\n{arm}\n        _ => discard(),\n    }}\n}}",
        "    prepare();\n".repeat(85)
    );
    fs::write(root.join("main.rs"), &source)?;
    refresh(root)?;
    for budget in [1, 1200] {
        let pack = build_context_pack(
            root,
            "PacketReady",
            ContextLevel::L2,
            budget,
            None,
            None,
            &[],
        )?;
        let acf = format::render_context_acf(&pack);
        assert_eq!(pack.used_tokens, atlas_core::count_tokens(&acf));
        assert!(pack.items.iter().all(|item| item.code_slice.is_none()));
        let span = if budget == 1 {
            &pack.compact_target.as_ref().unwrap().span
        } else {
            &pack.read_spans[0]
        };
        assert_eq!(span.path, "main.rs");
        let read = source
            .lines()
            .take(span.end_line as usize)
            .skip(span.start_line as usize - 1)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(read, arm, "{acf}");
    }
    Ok(())
}

#[test]
fn tiny_context_budget_returns_one_target_without_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let folder = "Mixed9Zebra7Quartz3".repeat(7);
    fs::create_dir_all(root.join(&folder)).unwrap();
    let file = format!("{folder}/threshold.py");
    fs::write(
        root.join(file.as_str()),
        "def threshold_example():\n    return True\n",
    )
    .unwrap();
    refresh(root).unwrap();
    let query = format!("{file}:threshold_example");
    let session = Some("budget");
    let full = build_context_pack(root, &query, ContextLevel::L1, 250, session, None, &[]).unwrap();
    assert!(format::render_context_acf(&full).contains(&file));
    let known = build_context_pack(root, &query, ContextLevel::L1, 60, session, None, &[]).unwrap();
    assert_eq!(
        format::render_context_acf(&known),
        "Requested file, lines 1-2\n"
    );
    assert!(known.compact_target.as_ref().unwrap().path_in_query);
    assert!(known.used_tokens <= 60);
    let repeated =
        build_context_pack(root, &query, ContextLevel::L1, 60, session, None, &[]).unwrap();
    assert_eq!(
        format::render_context_acf(&repeated),
        format::render_context_acf(&known)
    );

    let by_name = context(root, "threshold_example", 20).unwrap();
    assert_eq!(by_name.acf, format!("{file}:1-2\n"));
    let target = by_name.compact_target.unwrap();
    assert_eq!(target.span.path, file);
    assert!(!target.path_in_query);
    assert_eq!(
        by_name.estimated_tokens,
        atlas_core::count_tokens(&by_name.acf)
    );
    assert!(by_name.estimated_tokens > 20);

    fs::write(
        root.join(&file),
        "\ndef threshold_example():\n    return False\n",
    )
    .unwrap();
    let stale = build_context_pack(root, &query, ContextLevel::L1, 60, session, None, &[]).unwrap();
    assert_eq!(
        format::render_context_acf(&stale),
        "Requested file, lines 1-2 !stale\n"
    );

    let zero = build_context_pack(root, &query, ContextLevel::L1, 0, session, None, &[]).unwrap();
    assert!(zero.budget_exhausted && zero.compact_target.is_none());
    assert!(format::render_context_acf(&zero).is_empty());
}

#[test]
fn v035_barrel_files_do_not_block_chain_anchor_and_fallback_test_checks_anchor_assertions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut big_fn = String::from("pub fn build_pack_cache(stale_flag: bool) -> bool {\n");
    big_fn.push_str("    if stale_flag {\n        return check_stale_hash();\n    }\n");
    for i in 0..90 {
        big_fn.push_str(&format!("    let _step_{i} = {i};\n"));
    }
    big_fn.push_str("    false\n}\npub fn check_stale_hash() -> bool { true }\n");

    for (path, source) in [
        ("src/booking/index.ts", "export { cancelOrderByToken, type TokenBooking } from './customer';\nexport { commitStatusChange } from './transitions';\n// customer booking cancellation by link token status transition database write\n"),
        ("src/booking/customer.ts", "import { commitStatusChange } from './transitions';\nexport type TokenBooking = { id: string; status: string };\nexport async function cancelOrderByToken(token: string) {\n  return commitStatusChange(token);\n}\n"),
        ("src/booking/transitions.ts", "import { prisma } from './db';\nexport async function commitStatusChange(token: string) {\n  return prisma.booking.updateMany({ where: { token }, data: { status: 'CANCELLED' } });\n}\n"),
        ("src/booking/db.ts", "export const prisma = new PrismaClient();\n"),
        ("prisma/schema.prisma", "model Booking {\n  id String @id\n  token String\n  status String\n}\n"),
        ("src/api/cancel/route.ts", "import { cancelOrderByToken } from '../../booking';\nexport async function POST(token: string) {\n  return cancelOrderByToken(token);\n}\n"),
        ("src/booking/cancel.int.test.ts", "import { cancelOrderByToken } from './customer';\nit('cancels booking by token and updates database status', async () => {\n  expect(await cancelOrderByToken('tok')).toBeTruthy();\n});\n"),
        ("crates/query.rs", big_fn.as_str()),
        ("tests/meta_test.rs", "#[test]\nfn context_verification_ranking_meta() {\n    // mentions stale cache session repeat words without calling anchor\n    assert_eq!(1, 1);\n}\n\n#[test]\nfn cache_freshness_detects_stale_after_edit() {\n    let stale = build_pack_cache(true);\n    assert!(stale);\n}\n"),
    ] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), source).unwrap();
    }
    refresh(root).unwrap();

    // 1. Barrel index.ts & type alias must not prevent finding executable anchor + write chain + test
    let cancel_q =
        "customer booking cancellation by link token status transition database write existing test";
    let cancel_pack =
        build_context_pack(root, cancel_q, ContextLevel::L2, 1400, None, None, &[]).unwrap();
    let cancel_acf = format::render_context_acf(&cancel_pack);
    assert_eq!(
        cancel_pack.items[0].node.name, "cancelOrderByToken",
        "{cancel_acf}"
    );
    assert!(
        cancel_acf.contains("POST")
            && cancel_acf.contains("write")
            && cancel_acf.contains("cancels booking by token"),
        "{cancel_acf}"
    );

    // 2. Fallback test scoring selects the test that actually calls anchor & asserts stale,
    //    and large (>80-line) anchor function gets an expanded (~48-line) primary read window.
    let cache_q = "build_pack_cache stale cache freshness session repeat test";
    let cache_pack =
        build_context_pack(root, cache_q, ContextLevel::L2, 1400, None, None, &[]).unwrap();
    let cache_acf = format::render_context_acf(&cache_pack);
    assert!(
        cache_acf.contains("cache_freshness_detects_stale_after_edit")
            && !cache_acf.contains("context_verification_ranking_meta"),
        "{cache_acf}"
    );
    let primary_span = &cache_pack.read_spans[0];
    assert!(
        primary_span.end_line - primary_span.start_line >= 40,
        "Expected expanded window for >80-line anchor, got {primary_span:?}"
    );
}

#[test]
fn v040_proofs_ast_aligned_reads_hubs_edit_impact_and_shortest_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Build a 34-line medium function `loadActor` (lines 2..35) to verify AST-aligned `[read]`
    // snaps to the full function (2..35) instead of cutting off at +24 lines!
    let mut medium_fn = String::from(
        "import { prisma } from '../db';\nexport async function loadActor(sessionId: string) {\n",
    );
    medium_fn.push_str("  if (!sessionId) { return null; }\n");
    for i in 0..28 {
        medium_fn.push_str(&format!("  const step_{i} = {i};\n"));
    }
    medium_fn.push_str("  return prisma.staff.findFirst();\n}\n");

    for (path, source) in [
        ("prisma/schema.prisma", "model Staff {\n  id String @id\n  disabled Boolean\n}\n"),
        ("src/db.ts", "export const prisma = new PrismaClient();\n"),
        ("src/auth/actor.ts", medium_fn.as_str()),
        ("src/auth/guard.ts", "import { loadActor } from './actor';\nexport async function requireStaff(sid: string) {\n  if (sid === 'expired') { return null; }\n  return loadActor(sid);\n}\n"),
        ("src/app/api/staff/a/route.ts", "import { loadActor } from '../../../../auth/actor';\nexport async function GET() { return loadActor('a'); }\n"),
        ("src/app/api/staff/b/route.ts", "import { loadActor } from '../../../../auth/actor';\nexport async function POST() { return loadActor('b'); }\n"),
        ("src/app/api/staff/c/route.ts", "import { loadActor } from '../../../../auth/actor';\nexport async function PUT() { return loadActor('c'); }\n"),
        ("src/app/api/staff/d/route.ts", "import { loadActor } from '../../../../auth/actor';\nexport async function DELETE() { return loadActor('d'); }\n"),
        ("src/ui/panel.tsx", "export function StaffPanel() {\n  return fetch(`/api/staff/${'a'}`);\n}\n"),
        ("src/auth/actor.test.ts", "import { requireStaff } from './guard';\nit('rejects expired session before loading actor', async () => {\n  expect(await requireStaff('expired')).toBeNull();\n});\n"),
    ] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), source).unwrap();
    }
    refresh(root).unwrap();

    // 1. L0 includes `[subsystems]` and `[hubs]` (loadActor has 5 distinct callers -> hub!)
    let l0 = build_context_pack(root, "", ContextLevel::L0, 1200, None, None, &[]).unwrap();
    let l0_acf = format::render_context_acf(&l0);
    assert!(
        l0_acf.contains("[subsystems]")
            && l0_acf.contains("[hubs]")
            && l0_acf.contains("loadActor"),
        "{l0_acf}"
    );

    // 2. L2 diagnostic query produces `[proof]` with real assertion/call lines AND snaps 34-line
    //    `loadActor` `[read]` window to full function end (line 35) without mid-function truncation!
    let diag = build_context_pack(
        root,
        "why expired staff session fails when loading actor test",
        ContextLevel::L2,
        1500,
        None,
        None,
        &[],
    )
    .unwrap();
    let diag_acf = format::render_context_acf(&diag);
    assert!(diag_acf.contains("[proof]"), "{diag_acf}");
    assert!(diag_acf.contains("toBeNull()"), "{diag_acf}");
    let actor_span = diag
        .read_spans
        .iter()
        .find(|s| s.path == "src/auth/actor.ts")
        .expect("expected read span on actor.ts");
    assert_eq!(
        (actor_span.start_line, actor_span.end_line),
        (2, 33),
        "Expected AST-snapped full function span 2..=33, got {actor_span:?}"
    );

    // 3. Edit-intent query surfaces `hub:5` badge AND `<- impact` caller sites!
    let edit_pack = build_context_pack(
        root,
        "change signature of loadActor and add parameter",
        ContextLevel::L2,
        1500,
        None,
        None,
        &[],
    )
    .unwrap();
    let edit_acf = format::render_context_acf(&edit_pack);
    assert!(
        edit_acf.contains("hub:5") && edit_acf.contains("<- impact"),
        "{edit_acf}"
    );

    // 4. Shortest path A↔B connects UI `StaffPanel` -> template API route -> `loadActor` -> Prisma `Staff`!
    let (_, path_opt) = atlas_core::inspect_path(root, "StaffPanel", "Staff", 6).unwrap();
    let sp = path_opt.expect("Expected shortest path from UI StaffPanel to Prisma model Staff");
    assert!(sp.hops.len() >= 3, "{sp:?}");
    let path_acf = format::render_path_acf(1, "StaffPanel", "Staff", Some(&sp));
    assert!(
        path_acf.contains("StaffPanel")
            && path_acf.contains("loadActor")
            && path_acf.contains("Staff"),
        "{path_acf}"
    );
}

#[test]
fn long_keyword_query_identifier_boost() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Distractor files full of generic "customer reviews outbound" terms
    for idx in 1..=6 {
        let p = root.join(format!("src/app/reviews/page_{idx}.ts"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            format!(
                "export async function renderCustomerReviewsPage{idx}() {{\n  // customer reviews showcase outbound settings\n  return {idx};\n}}\n"
            ),
        )
        .unwrap();
    }

    // Target file where `acceptanceId` and `review_request` live inside body/params, not as function name
    fs::create_dir_all(root.join("src/modules/reviews")).unwrap();
    fs::write(
        root.join("src/modules/reviews/session.ts"),
        "export function helperPad() { return 0; }\n\nexport async function openReviewSession(input: { bookingId: string; acceptanceId: string }) {\n  const scenario = 'review_request';\n  return { scenario, acceptanceId: input.acceptanceId };\n}\n",
    )
    .unwrap();

    refresh(root).unwrap();

    // Exact 14-word keyword-soup query from real Codex session where `acceptanceId` sits at word #13
    let soup_query = "customer reviews stage 06 review_request scenarios enqueue outbound Telegram WhatsApp inbound callback acceptanceId tests";
    let pack =
        build_context_pack(root, soup_query, ContextLevel::L2, 1600, None, None, &[]).unwrap();
    let acf = format::render_context_acf(&pack);
    assert!(
        acf.contains("src/modules/reviews/session.ts") && acf.contains("openReviewSession"),
        "Expected `openReviewSession` in `session.ts` to resist keyword soup dilution:\n{acf}"
    );
}

#[test]
fn v043_mixed_go_tsx_ranking_memory_quota_and_oop_class_only_queries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. Mixed Go + TSX repo (polyglot ops pattern)
    fs::write(root.join("go.mod"), "module personal-lab\n\ngo 1.24\n").unwrap();
    fs::create_dir_all(root.join("internal/budget")).unwrap();
    fs::write(
        root.join("internal/budget/store.go"),
        "// Package budget reserves resources in SQLite before project start.\npackage budget\n\ntype Store struct {\n\tdbPath string\n}\n\nfunc OpenStore(dbPath string) *Store {\n\treturn &Store{dbPath: dbPath}\n}\n\nfunc (s *Store) ReserveSqliteBudget(project string, megabytes int) error {\n\treturn nil\n}\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("web/src")).unwrap();
    fs::write(
        root.join("web/src/main.tsx"),
        "export function navigate(page: number) {\n  return page + 1;\n}\n",
    )
    .unwrap();

    // 2. OOP Java classes with long field headers (`CastManager` -> `SpellRegistry`)
    fs::create_dir_all(root.join("src/main/java/magica")).unwrap();
    let mut cast_mgr = String::from("package magica;\n\npublic class CastManager {\n");
    for i in 1..=20 {
        cast_mgr.push_str(&format!("    private int fieldPad{i} = {i};\n"));
    }
    cast_mgr.push_str("    public CastManager() {}\n\n");
    cast_mgr.push_str("    public boolean performSpellCast(String spellId) {\n        return SpellRegistry.lookupSpell(spellId);\n    }\n}\n");
    fs::write(root.join("src/main/java/magica/CastManager.java"), cast_mgr).unwrap();

    let mut spell_reg = String::from("package magica;\n\npublic class SpellRegistry {\n");
    for i in 1..=20 {
        spell_reg.push_str(&format!("    private static int slotPad{i} = {i};\n"));
    }
    spell_reg.push_str("    public static boolean lookupSpell(String spellId) {\n        return spellId != null && !spellId.isEmpty();\n    }\n}\n");
    fs::write(
        root.join("src/main/java/magica/SpellRegistry.java"),
        spell_reg,
    )
    .unwrap();

    let phases = std::sync::Mutex::new(Vec::new());
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    atlas_core::update(
        root,
        atlas_core::IndexJob {
            rebuild: false,
            cancelled: &cancelled,
            progress: &|p| phases.lock().unwrap().push(p.phase),
        },
    )
    .unwrap();
    assert!(
        phases.lock().unwrap().iter().any(|p| p == "ready"),
        "Expected index job to reach ready phase: {:?}",
        phases.lock().unwrap()
    );

    // A) Go backend query must rank `internal/budget/store.go` ahead of `web/src/main.tsx`
    let go_pack = build_context_pack(
        root,
        "budget store reserve sqlite",
        ContextLevel::L2,
        1200,
        None,
        None,
        &[],
    )
    .unwrap();
    let go_acf = format::render_context_acf(&go_pack);
    assert!(
        go_pack
            .items
            .first()
            .is_some_and(|first| first.node.span.path == "internal/budget/store.go"),
        "Expected Go `store.go` symbol at S1 instead of TSX:\n{go_acf}"
    );

    // B) Verbose `[memory]` entries must be quota-capped at compact `max_tokens = 450`
    for idx in 1..=3 {
        memory::record(
            root,
            memory::RecordMemoryInput {
                kind: "decision".into(),
                title: format!("Budget architecture note {idx} for sqlite store"),
                summary: "Detailed architectural explanation describing how budget store reservations persist across process restarts in SQLite with strict atomic transactions, quota enforcement, rollback invariants, and recovery semantics for production nodes.".repeat(2),
                details: String::new(),
                anchors: vec!["internal/budget/store.go".into()],
                tags: vec!["budget".into(), "sqlite".into()],
                agent: "codex".into(),
            },
        )
        .unwrap();
    }
    let tight_pack = build_context_pack(
        root,
        "budget store reserve sqlite",
        ContextLevel::L2,
        450,
        None,
        None,
        &[],
    )
    .unwrap();
    let tight_acf = format::render_context_acf(&tight_pack);
    assert!(
        tight_pack.used_tokens <= 450,
        "Exceeded 450 budget: {}",
        tight_pack.used_tokens
    );
    assert!(
        tight_pack.memories.len() <= 2,
        "Expected memory quota to trim verbose memories at 450 tokens, got {}:\n{tight_acf}",
        tight_pack.memories.len()
    );
    assert!(
        tight_acf.contains("[focus]") && tight_acf.contains("ReserveSqliteBudget"),
        "Expected code focus to survive alongside capped memory:\n{tight_acf}"
    );

    // C) Class-only OOP query `"CastManager SpellRegistry"` must synthesize method-level `[chain]`
    //    and target `performSpellCast` (line >= 20) in `[read]` rather than line 1 class header!
    let oop_pack = build_context_pack(
        root,
        "CastManager SpellRegistry",
        ContextLevel::L2,
        1200,
        None,
        None,
        &[],
    )
    .unwrap();
    let oop_acf = format::render_context_acf(&oop_pack);
    assert!(
        oop_acf.contains("[chain]")
            && oop_acf.contains("performSpellCast")
            && oop_acf.contains("lookupSpell"),
        "Expected method-level `[chain]` between CastManager.performSpellCast and SpellRegistry.lookupSpell:\n{oop_acf}"
    );
    assert!(
        oop_pack
            .read_spans
            .first()
            .is_some_and(|s| s.path.ends_with("CastManager.java") && s.start_line >= 18),
        "Expected `[read]` to target `performSpellCast` body instead of line-1 class header, got {:?}:\n{oop_acf}",
        oop_pack.read_spans
    );
}

#[test]
fn v061_excerpt_subword_filestem_constants_and_guide_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join("cmd/labweb")).unwrap();
    fs::create_dir_all(root.join("src/CrimsonEye")).unwrap();

    fs::write(
        root.join("cmd/labweb/terminal.go"),
        "package main\n\ntype session struct {\n\tdone bool\n\tclosing bool\n\tpinned bool\n\tready bool\n}\n\nfunc (s *session) serve() bool { return s.ready }\n",
    )
    .unwrap();
    fs::write(
        root.join("cmd/labweb/idle.go"),
        "package main\n\nimport \"time\"\n\nconst idleLimit = 30 * time.Minute\n\nfunc (s *session) schedule() {\n\tif s.done || s.closing || s.pinned || !s.ready {\n\t\treturn\n\t}\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/CrimsonEye/WallpaperProcess.cs"),
        "namespace CrimsonEye;\ninternal sealed class WallpaperProcess {\n    public bool Ready => true;\n    public bool TimedOut => age > 12 && !Ready;\n    public static void SetAutoStart(bool enabled) {\n        // Software\\Microsoft\\Windows\\CurrentVersion\\Run --startup-wallpaper\n    }\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/CrimsonEye/DesktopOcclusion.cs"),
        "namespace CrimsonEye;\ninternal static class DesktopOcclusion {\n    public static bool IsCovered(int area, int behind) => area > behind;\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/CrimsonEye/EyeWindow.cs"),
        "namespace CrimsonEye;\ninternal sealed class EyeWindow {\n    private readonly FrameTicker ticker = new();\n    private void UpdatePreviewOcclusion() {\n        if (DesktopOcclusion.IsCovered(1, 0)) ticker.Stop();\n    }\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/CrimsonEye/FrameTicker.cs"),
        "namespace CrimsonEye;\ninternal sealed class FrameTicker {\n    public FrameTicker() {}\n    public void Stop() {}\n}\n",
    )
    .unwrap();

    refresh(root).unwrap();
    assert!(root.join(".codeatlas/.gitignore").is_file());

    // 1. Go const + filename stem `idle.go` + L2 `[excerpt]`
    let idle_pack = build_context_pack(
        root,
        "terminal session idle timeout",
        ContextLevel::L2,
        1350,
        None,
        None,
        &[],
    )
    .unwrap();
    let idle_acf = format::render_context_acf(&idle_pack);
    assert!(
        idle_acf.contains("cmd/labweb/idle.go") && idle_acf.contains("[excerpt]"),
        "Expected `cmd/labweb/idle.go` and `[excerpt]` in L2 ACF:\n{idle_acf}"
    );
    assert!(
        idle_pack.items.iter().all(|i| i.code_slice.is_none()),
        "L2 items must keep `code_slice = None` so L3 upgrade remains distinct"
    );

    // Tight budget drops `[excerpt]` cleanly without failing budget limit
    let tight = build_context_pack(
        root,
        "terminal session idle timeout",
        ContextLevel::L2,
        320,
        None,
        None,
        &[],
    )
    .unwrap();
    assert!(tight.primary_excerpt.is_none() && tight.used_tokens <= 320);

    // 2. Compound subword `autostart` -> `SetAutoStart` & C# expression-bodied `TimedOut =>`
    let wall_pack = build_context_pack(
        root,
        "wallpaper autostart ready timeout",
        ContextLevel::L2,
        1400,
        None,
        None,
        &[],
    )
    .unwrap();
    let wall_acf = format::render_context_acf(&wall_pack);
    assert!(
        wall_acf.contains("WallpaperProcess.cs")
            && (wall_acf.contains("SetAutoStart") || wall_acf.contains("TimedOut")),
        "Expected SetAutoStart / TimedOut in WallpaperProcess.cs:\n{wall_acf}"
    );

    // 3. Multi-term feature query must not let single utility class `FrameTicker` drop `Occlusion`
    let occ_pack = build_context_pack(
        root,
        "preview occlusion timer FrameTicker",
        ContextLevel::L2,
        1500,
        None,
        None,
        &[],
    )
    .unwrap();
    let occ_acf = format::render_context_acf(&occ_pack);
    assert!(
        occ_acf.contains("DesktopOcclusion.cs") || occ_acf.contains("UpdatePreviewOcclusion"),
        "Expected occlusion implementation in focus/chain rather than FrameTicker hijack:\n{occ_acf}"
    );

    // 4. Upgrading an existing v0.5.0/v0.6.0 AGENTS.md guide block in-place succeeds
    let old_guide = format!(
        "# Team Rules\n\n<!-- codeatlas:begin -->\n## CodeAtlas\n\n{}\n<!-- codeatlas:end -->\n",
        "1. Call `atlas_context` first with a short focused query (3-6 terms or known symbol names; avoid dumping 10+ mixed keywords). The default level is `L2`. Pass `project` when the MCP server serves multiple repositories or has no workspace.\n\
2. Check `[chain]` and `[proof]` first, then Read the relevant L2 `[read]` windows you still need to inspect or edit. Stop navigating when those lines answer the task. Use one `atlas_inspect` (`flow`, `impact`, or `path` with `to`) for a missing link on known targets, or one `atlas_search` for a missing target.\n\
3. After `git merge`, `rebase`, or branch switches that bring in new modules, call `atlas_context` again for the merged area (run `atlas_refresh` first if the header shows `stale=1`).\n\
4. Record key bug fixes or architectural choices via `atlas_memory({ action: \"record\", kind: \"solved_bug\"|\"decision\", title, summary, anchors })` (or `atlas_handoff`)."
    );
    fs::write(root.join("AGENTS.md"), old_guide).unwrap();
    assert!(install_agent_guide(root, "agents").unwrap().updated);
    let upgraded = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(
        upgraded.contains("[excerpt]") && upgraded.contains("skip it on routine lookups"),
        "Expected upgraded guide text:\n{upgraded}"
    );
}
