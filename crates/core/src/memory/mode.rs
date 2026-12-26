//! Local policy and explicit, previewed Git visibility changes.
use super::{backup, memory_dir};
use crate::{
    exports,
    git::{git, read_rules, repository},
    index, index_dir, validate_index_dir,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

const FILES: [&str; 4] = [
    "decisions.jsonl",
    "solved_bugs.jsonl",
    "known_issues.jsonl",
    "conventions.json",
];
const POLICY: &str = "runtime/memory-mode.json";
const BEGIN: &str = "# CodeAtlas memory begin";
const END: &str = "# CodeAtlas memory end";

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Policy {
    pub disabled: bool,
    shared: Vec<String>,
    pub epoch: String,
}

pub(crate) fn load(root: &Path) -> Result<Policy> {
    let path = index_dir(root).join(POLICY);
    match path.symlink_metadata() {
        Ok(meta) => ensure!(
            meta.is_file() && !crate::is_reparse_point(&meta) && meta.len() < 4096,
            "Invalid memory mode file"
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Policy::default()),
        Err(e) => return Err(e.into()),
    }
    validate_index_dir(root)?;
    backup::regular_dir(path.parent().unwrap())?;
    match fs::read(&path) {
        Ok(bytes) => {
            let mut policy: Policy =
                serde_json::from_slice(&bytes).context("Invalid memory mode")?;
            policy.epoch = blake3::hash(&bytes).to_string();
            Ok(policy)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Policy::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn require_enabled(root: &Path) -> Result<()> {
    ensure!(
        !load(root)?.disabled,
        "Project memory is disabled. Enable Personal or Shared in Desktop."
    );
    Ok(())
}

fn current(root: &Path) -> Result<Policy> {
    let mut p = load(root)?;
    // A clone receives the project rules but never the local policy.
    if p.epoch.is_empty() {
        let text = read_rules(&root.join(".gitignore"))?;
        if let Some((_, block)) = text.split_once(BEGIN) {
            let body = block.split(END).next().unwrap_or_default();
            for file in FILES {
                if body
                    .lines()
                    .any(|l| l == format!("!/.codeatlas/memory/{file}"))
                {
                    p.shared.push(file.into());
                }
            }
        }
    }
    Ok(p)
}

impl Policy {
    pub(crate) fn check(&self, root: &Path) -> Result<()> {
        ensure!(
            self.epoch == load(root)?.epoch,
            "Memory mode changed during the request. Retry."
        );
        Ok(())
    }

    fn label(&self) -> &'static str {
        if self.disabled {
            "Disabled"
        } else if self.shared.is_empty() {
            "Personal"
        } else {
            "Shared"
        }
    }
}

pub(crate) fn name(root: &Path) -> &'static str {
    current(root).map(|p| p.label()).unwrap_or("Unknown")
}

fn block(level: usize, files: &[String]) -> String {
    let mut lines = vec![BEGIN.to_owned()];
    if files.is_empty() {
        lines.push("/.codeatlas/".into());
    } else {
        let prefix = ["/.codeatlas/memory/", "/memory/", "/"][level];
        let rules = match level {
            0 => "!/.codeatlas/\n/.codeatlas/*\n!/.codeatlas/memory/\n/.codeatlas/memory/*",
            1 => "/*\n!/memory/\n/memory/*",
            _ => "/*",
        };
        lines.push(rules.into());
        lines.extend(files.iter().map(|f| format!("!{prefix}{f}")));
    }
    lines.push(END.into());
    lines.join("\n")
}

struct Edit {
    path: PathBuf,
    before: String,
    after: String,
    existed: bool,
}

fn plan_rule(
    root: &Path,
    level: usize,
    files: &[String],
    edits: &mut Vec<Edit>,
    diff: &mut String,
) -> Result<()> {
    let rel = [
        ".gitignore",
        ".codeatlas/.gitignore",
        ".codeatlas/memory/.gitignore",
    ][level];
    let path = root.join(rel);
    let before = read_rules(&path)?;
    let existed = path.try_exists()?;
    let eol = if before.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut after = before.clone();
    let mut changes = String::new();
    if before.contains(BEGIN) || before.contains(END) {
        let start = before.find(BEGIN).context("Missing memory block start")?;
        let end = before.find(END).context("Missing memory block end")? + END.len();
        ensure!(
            start < end
                && (start == 0 || before[..start].ends_with('\n'))
                && (end == before.len() || before[end..].starts_with(eol))
                && before.matches(BEGIN).count() == 1
                && before.matches(END).count() == 1,
            "Ambiguous block in {rel}"
        );
        let old = before[start..end].replace("\r\n", "\n");
        ensure!(
            (0..16).any(|bits| {
                let selected = FILES
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| bits & (1 << i) != 0)
                    .map(|(_, s)| s.to_string())
                    .collect::<Vec<_>>();
                (level == 0 || bits != 0) && old == block(level, &selected)
            }),
            "Edited CodeAtlas block in {rel}. Review manually."
        );
        for l in old.lines() {
            changes.push_str(&format!("-{l}\n"));
        }
        after.replace_range(
            start..end + if end < before.len() { eol.len() } else { 0 },
            "",
        );
    } else if level > 0
        && (files.is_empty()
            || before.is_empty()
            || (level == 1 && before.replace("\r\n", "\n") == exports::DOT_CODEATLAS_GITIGNORE))
    {
        return Ok(());
    }
    if level == 0 || !files.is_empty() {
        if !after.is_empty() && !after.ends_with('\n') {
            after.push_str(eol);
        }
        for l in block(level, files).lines() {
            changes.push_str(&format!("+{l}\n"));
            after.push_str(l);
            after.push_str(eol);
        }
    }
    if before != after {
        diff.push_str(&format!("{rel}\n{changes}"));
        edits.push(Edit {
            path,
            before,
            after,
            existed,
        });
    }
    Ok(())
}

fn inspect_git(root: &Path, selected: &[String], verify: bool) -> Result<String> {
    let mut paths = FILES.map(|s| format!(".codeatlas/memory/{s}")).to_vec();
    paths.extend(
        [
            "index.db",
            "index.db-wal",
            "runtime/memory-mode.json",
            "config.json",
            "history/changes.jsonl",
            "memory/other.jsonl",
        ]
        .map(|p| format!(".codeatlas/{p}")),
    );
    let out = git(
        root,
        &["check-ignore", "--no-index", "-v", "-z", "--stdin"],
        Some(&paths.join("\0")),
    )?;
    let mut ignored = Vec::new();
    let mut report = String::new();
    let fields: Vec<_> = out
        .split(|b| *b == 0)
        .map(String::from_utf8_lossy)
        .collect();
    for row in fields.chunks_exact(4) {
        let line = format!("{}:{} {} → {}\n", row[0], row[1], row[2], row[3]);
        if !report.contains(&line) {
            report.push_str(&line);
        }
        if !row[2].starts_with('!') {
            ignored.push(row[3].as_ref());
        }
    }
    let allowed = |p: &str| {
        p.strip_prefix(".codeatlas/memory/")
            .is_some_and(|f| selected.iter().any(|v| v == f))
    };
    for tracked in git(root, &["ls-files", "-z", "--", ".codeatlas"], None)?
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
    {
        let p = String::from_utf8_lossy(tracked);
        report.push_str(&format!("Tracked: {p}\n"));
        ensure!(
            selected.is_empty() || allowed(&p),
            "Already tracked: {p}. Review Git before sharing."
        );
    }
    if verify {
        for p in paths {
            ensure!(
                ignored.contains(&p.as_str()) != allowed(&p),
                "Unexpected Git visibility for {p}.\n{report}"
            );
        }
        let others = git(
            root,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                ".codeatlas",
            ],
            None,
        )?;
        for p in others.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let name = std::str::from_utf8(p)?;
            ensure!(allowed(name), "Unexpected visible file {name}");
        }
    }
    Ok(report)
}

fn publish(root: &Path, edits: &[Edit], policy: &Policy, verify: bool) -> Result<()> {
    let mut applied = Vec::new();
    let result = (|| {
        // Protect the children before opening the parent.
        for e in edits.iter().rev() {
            ensure!(
                read_rules(&e.path)? == e.before && e.path.try_exists()? == e.existed,
                "Rules changed. Preview again."
            );
            exports::text_file(&e.path, &e.after)?;
            applied.push(e);
        }
        if verify {
            inspect_git(root, &policy.shared, true)?;
        }
        exports::atomic_json(&index_dir(root).join(POLICY), policy)
    })();
    if let Err(error) = result {
        for e in applied.into_iter().rev() {
            ensure!(
                read_rules(&e.path)? == e.after,
                "{error}. Rules changed during rollback. Check Git."
            );
            if e.existed {
                exports::text_file(&e.path, &e.before)?;
            } else {
                fs::remove_file(&e.path)?;
            }
        }
        return Err(error);
    }
    Ok(())
}

pub fn configure(
    root: &Path,
    target: Option<&str>,
    files: &[String],
    apply: Option<&str>,
) -> Result<Value> {
    validate_index_dir(root)?;
    ensure!(index_dir(root).is_dir(), "Index this project first.");
    let _guard = backup::lock(root)?;
    index::reject_link(&index_dir(root).join(POLICY))?;
    let old = current(root)?;
    let mut counts = serde_json::Map::new();
    let mut digest = blake3::Hasher::new();
    for file in FILES {
        let path = memory_dir(root).join(file);
        index::reject_link(&path)?;
        if path.try_exists()? {
            let raw = fs::read(path)?;
            digest.update(file.as_bytes()).update(&raw);
            let count = if file == "conventions.json" {
                let c: super::Conventions = serde_json::from_slice(&raw)?;
                c.rules.len()
                    + c.archived_rules.len()
                    + c.architecture_boundaries.len()
                    + c.preferred_patterns.len()
            } else {
                std::str::from_utf8(&raw)?
                    .lines()
                    .filter(|s| !s.trim().is_empty())
                    .count()
            };
            counts.insert(file.into(), json!(count));
        }
    }
    let mut view = json!({"mode":old.label(),"shared":old.shared,"counts":counts});
    let Some(target) = target else {
        return Ok(view);
    };
    let selected: Vec<String> = FILES
        .iter()
        .filter(|f| files.iter().any(|s| s == **f))
        .map(|f| f.to_string())
        .collect();
    ensure!(
        matches!(target, "Personal" | "Disabled" | "Shared")
            && (target == "Shared") == !selected.is_empty()
            && selected.len() == files.len()
            && selected.iter().all(|s| counts.contains_key(s)),
        "Choose existing memory files for Shared only."
    );
    let mut edits = Vec::new();
    let mut diff = String::new();
    let repo = repository(root);
    ensure!(
        repo || target != "Shared",
        "Shared requires a Git working tree."
    );
    let mut rules = String::new();
    if repo {
        rules = inspect_git(root, &selected, false)?;
        if !selected.is_empty() || !old.shared.is_empty() || inspect_git(root, &[], true).is_err() {
            for level in 0..3 {
                plan_rule(root, level, &selected, &mut edits, &mut diff)?;
            }
        }
    }
    digest.update(&serde_json::to_vec(&(
        root, &old, target, &selected, &rules, &diff,
    ))?);
    for e in &edits {
        digest.update(e.before.as_bytes());
    }
    let token = digest.finalize().to_string();
    if let Some(expected) = apply {
        ensure!(
            expected == token,
            "Memory or Git rules changed. Preview again."
        );
        let policy = Policy {
            disabled: target == "Disabled",
            shared: selected,
            epoch: format!("{:?}", SystemTime::now()),
        };
        publish(root, &edits, &policy, repo)?;
        return Ok(json!({"mode":policy.label(),"shared":policy.shared,"counts":counts}));
    }
    view["preview"] = json!({"token":token,"diff":diff,"rules":rules});
    Ok(view)
}
