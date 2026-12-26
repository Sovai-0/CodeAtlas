use atlas_core::{git, update, IndexJob};
use std::{fs, path::Path, process::Command, sync::atomic::AtomicBool};

fn run(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    output.stdout
}

fn refresh(root: &Path) -> atlas_core::Change {
    update(
        root,
        IndexJob {
            cancelled: &AtomicBool::new(false),
            rebuild: false,
            progress: &|_| {},
        },
    )
    .unwrap()
}

#[test]
fn local_rule_preserves_git_status_and_user_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "-q"]);
    let exclude = root.join(".git/info/exclude");
    fs::write(&exclude, "# local\r\nother/").unwrap();
    let before = run(root, &["status", "--porcelain"]);
    for _ in 0..3 {
        let change = refresh(root);
        assert!(change.warnings.is_empty(), "{:?}", change.warnings);
        assert_eq!(run(root, &["status", "--porcelain"]), before);
        assert!(!root.join(".gitignore").exists());
        assert_eq!(
            fs::read(&exclude).unwrap(),
            b"# local\r\nother/\r\n/.codeatlas/\r\n"
        );
    }
    assert_eq!(git::memory_status(root).status, "ignored");
    fs::write(&exclude, "# user removed the rule").unwrap();
    refresh(root);
    assert_eq!(git::memory_status(root).status, "available");
    assert_eq!(fs::read(&exclude).unwrap(), b"# user removed the rule");
}

#[test]
fn memory_before_index_is_local() {
    use atlas_core::memory::{record, RecordMemoryInput};
    for kind in ["decision", "convention"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        run(root, &["init", "-q"]);
        record(
            root,
            RecordMemoryInput {
                kind: kind.into(),
                title: "Local note".into(),
                summary: "Keep private".into(),
                details: String::new(),
                anchors: vec![],
                tags: vec![],
                agent: "test".into(),
            },
        )
        .unwrap();
        assert!(run(root, &["status", "--porcelain"]).is_empty());
        assert_eq!(git::memory_status(root).status, "ignored");
        assert!(!root.join(".gitignore").exists());
    }
}

#[test]
fn nested_rule_is_literal_and_scoped_to_project() {
    let tmp = tempfile::tempdir().unwrap();
    run(tmp.path(), &["init", "-q"]);
    let nested = tmp.path().join("apps/[ab] folder");
    fs::create_dir_all(&nested).unwrap();
    let change = refresh(&nested);
    assert!(change.warnings.is_empty(), "{:?}", change.warnings);
    assert_eq!(git::memory_status(&nested).status, "ignored");
    let other = tmp.path().join("apps/a folder");
    fs::create_dir_all(&other).unwrap();
    assert_eq!(git::memory_status(&other).status, "available");
    use atlas_core::memory::{add_convention, mode::configure};
    add_convention(&nested, "Nested convention").unwrap();
    let selected = ["conventions.json".into()];
    let preview = configure(&nested, Some("Shared"), &selected, None).unwrap();
    configure(
        &nested,
        Some("Shared"),
        &selected,
        preview["preview"]["token"].as_str(),
    )
    .unwrap();
    assert_eq!(git::memory_status(&nested).available, 1);
    assert_eq!(git::memory_status(&other).status, "available");
}

#[test]
fn existing_memory_and_tracked_files_survive_updates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "-q"]);
    let memory = root.join(".codeatlas/memory");
    fs::create_dir_all(&memory).unwrap();
    fs::write(memory.join("decisions.jsonl"), b"\n").unwrap();
    run(root, &["add", "--", ".codeatlas/memory/decisions.jsonl"]);
    let tracked = run(root, &["ls-files", "--", ".codeatlas/memory"]);
    let rules = "# custom\r\n/.codeatlas/";
    fs::write(root.join(".gitignore"), rules).unwrap();
    let exclude = root.join(".git/info/exclude");
    fs::write(&exclude, "# existing\n/.codeatlas/\n").unwrap();
    refresh(root);
    refresh(root);
    let status = git::memory_status(root);
    assert_eq!(status.status, "tracked");
    assert_eq!(status.tracked, 1);
    assert_eq!(run(root, &["ls-files", "--", ".codeatlas/memory"]), tracked);
    assert_eq!(fs::read(memory.join("decisions.jsonl")).unwrap(), b"\n");
    assert_eq!(fs::read(root.join(".gitignore")).unwrap(), rules.as_bytes());
    assert_eq!(fs::read(exclude).unwrap(), b"# existing\n/.codeatlas/\n");
}

#[test]
fn project_rule_requires_current_preview_and_preserves_line_endings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let path = root.join(".gitignore");
    fs::write(&path, "# existing\r\n.next/").unwrap();
    refresh(root);
    assert_eq!(git::memory_status(root).status, "outside_git");
    let preview = git::root_ignore(root, None).unwrap();
    assert_eq!(preview.diff, "+/.codeatlas/");
    assert_eq!(fs::read(&path).unwrap(), b"# existing\r\n.next/");
    fs::write(&path, "# changed\r\n.next/").unwrap();
    assert!(git::root_ignore(root, Some(&preview.token)).is_err());
    let preview = git::root_ignore(root, None).unwrap();
    git::root_ignore(root, Some(&preview.token)).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        b"# changed\r\n.next/\r\n/.codeatlas/\r\n"
    );
    assert!(git::root_ignore(root, None).unwrap().diff.is_empty());
}

#[test]
fn linked_worktree_resolves_common_exclude_without_touching_siblings() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    fs::create_dir(&main).unwrap();
    run(&main, &["init", "-q"]);
    run(
        &main,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ],
    );
    run(&main, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    let linked = tmp.path().join("linked");
    let project = linked.join("app");
    fs::create_dir(&project).unwrap();
    assert!(refresh(&project).warnings.is_empty());
    assert!(run(&linked, &["status", "--porcelain"]).is_empty());
    assert!(fs::read_to_string(main.join(".git/info/exclude"))
        .unwrap()
        .contains("/app/.codeatlas/"));
    assert!(!linked.join(".gitignore").exists());
    assert!(!project.join(".gitignore").exists());
}

#[test]
fn exclude_failure_warns_and_keeps_local_index() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "-q"]);
    let exclude = root.join(".git/info/exclude");
    if exclude.exists() {
        fs::remove_file(&exclude).unwrap();
    }
    fs::create_dir(&exclude).unwrap();
    let change = refresh(root);
    assert!(change.warnings[0].contains("Git exclusion failed"));
    assert!(change.warnings[0].contains("git status"));
    assert!(atlas_core::has_index(root));
    assert!(!root.join(".gitignore").exists());
    assert_eq!(
        fs::read(root.join(".codeatlas/.gitignore")).unwrap(),
        b"/*\n"
    );
}
