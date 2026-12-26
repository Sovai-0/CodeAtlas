//! Local Git exclusions belong to repository setup, never the query or refresh hot path.
use crate::{index_dir, is_reparse_point, validate_index_dir};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MEMORY: &str = ".codeatlas/memory";
const RULE: &str = "/.codeatlas/";

pub(crate) fn repository(root: &Path) -> bool {
    root.ancestors().any(|dir| dir.join(".git").exists())
}

pub(crate) fn git(root: &Path, args: &[&str], probe: Option<&str>) -> Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    // A server may have inherited another checkout's Git environment.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        cmd.env_remove(name);
    }
    let mut child = cmd
        .arg("-C")
        .arg(root)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .stdin(if probe.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start Git")?;
    if let Some(path) = probe {
        let mut stdin = child.stdin.take().unwrap();
        // Git may have exited early, e.g. when the repository is unavailable.
        if let Err(err) = stdin.write_all(format!("{path}\0").as_bytes()) {
            drop(stdin);
            let _ = child.wait();
            return Err(err.into());
        }
    }
    let output = child.wait_with_output()?;
    if probe.is_some() && output.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    ensure!(
        output.status.success(),
        "Git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn ignored(root: &Path, path: &str) -> Result<bool> {
    let out = git(
        root,
        &["check-ignore", "-v", "--no-index", "-z", "--stdin"],
        Some(path),
    )?;
    // Verbose output also includes matching negations. Fields are source, line, pattern, path.
    Ok(out
        .split(|b| *b == 0)
        .nth(2)
        .is_some_and(|p| !p.starts_with(b"!")))
}

pub(crate) fn read_rules(path: &Path) -> Result<String> {
    match path.symlink_metadata() {
        Ok(meta) => {
            ensure!(
                meta.is_file() && !is_reparse_point(&meta),
                "Not a regular ignore file"
            );
            fs::read_to_string(path).context("Cannot read existing ignore rules")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

fn addition(text: &str, rule: &str) -> String {
    if text.lines().any(|line| line == rule) {
        return String::new();
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let separator = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        eol
    };
    format!("{separator}{rule}{eol}")
}

fn append(path: &Path, extra: &str) -> Result<()> {
    if !extra.is_empty() {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(extra.as_bytes())?;
    }
    Ok(())
}

fn install_local_rule(root: &Path) -> Result<()> {
    let paths = String::from_utf8(git(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
            "--show-prefix",
        ],
        None,
    )?)?;
    let mut lines = paths.lines();
    let path = Path::new(lines.next().context("Missing Git exclude path")?);
    let prefix = lines.next().context("Missing Git project prefix")?;
    ensure!(
        path.is_absolute() && path.ends_with("info/exclude") && lines.next().is_none(),
        "Invalid Git paths"
    );
    let mut rule = String::from("/");
    for c in prefix.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            rule.push('\\');
        }
        rule.push(c);
    }
    rule.push_str(".codeatlas/");
    let parent = path.parent().context("Missing Git info directory")?;
    fs::create_dir_all(parent)?;
    let info = parent.symlink_metadata()?;
    ensure!(
        info.is_dir() && !is_reparse_point(&info),
        "Invalid Git info directory"
    );
    let text = read_rules(path)?;
    append(path, &addition(&text, &rule))
        .with_context(|| format!("Cannot append {rule} to info/exclude"))?;
    ensure!(
        ignored(root, ".codeatlas/")?,
        "A higher-priority Git rule overrides {rule}"
    );
    Ok(())
}

pub(crate) fn initialize(root: &Path) -> Result<Option<String>> {
    // Existing projects own their Git rules, including intentional exceptions.
    let dir = index_dir(root);
    if dir.try_exists()? {
        return Ok(None);
    }
    let warning = if repository(root) {
        match install_local_rule(root) {
            Ok(()) => return Ok(None),
            Err(err) => Some(format!(
                "Git exclusion failed: {err:#}. Local data may be staged. Check git status and add /.codeatlas/ to this project's .gitignore manually."
            )),
        }
    } else {
        None
    };
    // Protect the new folder even if Git is installed or initialized later.
    // Never replace rules in a directory created by another process.
    match fs::create_dir(&dir) {
        Ok(()) => {
            fs::File::create_new(dir.join(".gitignore"))?.write_all(b"/*\n")?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => validate_index_dir(root)?,
        Err(err) => return Err(err.into()),
    }
    Ok(warning)
}

#[derive(Serialize)]
pub struct MemoryStatus {
    pub mode: &'static str,
    pub path: PathBuf,
    pub status: &'static str,
    pub tracked: usize,
    pub available: usize,
    pub decisions_ignored: Option<bool>,
    pub warning: Option<String>,
}

pub fn memory_status(root: &Path) -> MemoryStatus {
    let mut result = MemoryStatus {
        mode: crate::memory::mode::name(root),
        path: index_dir(root).join("memory"),
        status: "outside_git",
        tracked: 0,
        available: 0,
        decisions_ignored: None,
        warning: None,
    };
    if !repository(root) {
        return result;
    }
    let inspect = || -> Result<_> {
        let count = |args: &[&str]| -> Result<usize> {
            Ok(git(root, args, None)?.iter().filter(|&&b| b == 0).count())
        };
        Ok((
            count(&["ls-files", "-z", "--", MEMORY])?,
            count(&[
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
                "--",
                MEMORY,
            ])?,
            ignored(root, ".codeatlas/memory/decisions.jsonl")?,
        ))
    };
    match inspect() {
        Ok((tracked, available, ignored)) => {
            result.tracked = tracked;
            result.available = available;
            result.decisions_ignored = Some(ignored);
            result.status = if tracked > 0 {
                "tracked"
            } else if available > 0 || !ignored {
                "available"
            } else {
                "ignored"
            };
        }
        Err(err) => {
            result.status = "unavailable";
            result.warning = Some(format!("{err:#}. Check Git before committing."));
        }
    }
    result
}

pub fn memory_folder(root: &Path) -> Result<PathBuf> {
    validate_index_dir(root)?;
    let path = index_dir(root).join("memory");
    let meta = path
        .symlink_metadata()
        .context("Memory folder is missing")?;
    ensure!(
        meta.is_dir() && !is_reparse_point(&meta),
        "Invalid memory folder"
    );
    Ok(path)
}

#[derive(Serialize)]
pub struct IgnorePreview {
    pub path: PathBuf,
    pub diff: String,
    pub token: String,
}

/// Only append the displayed rule to the selected project's .gitignore.
pub fn root_ignore(root: &Path, apply: Option<&str>) -> Result<IgnorePreview> {
    ensure!(
        crate::memory::mode::name(root) != "Shared",
        "Switch to Personal before hiding shared files."
    );
    let path = root.join(".gitignore");
    let text = read_rules(&path)?;
    let token = blake3::hash(format!("{}\0{text}", path.display()).as_bytes()).to_string();
    let extra = if text
        .lines()
        .any(|line| matches!(line, ".codeatlas" | ".codeatlas/" | "/.codeatlas"))
    {
        String::new()
    } else {
        addition(&text, RULE)
    };
    if let Some(expected) = apply {
        ensure!(
            expected == token,
            "The project or .gitignore changed. Preview again."
        );
        append(&path, &extra)?;
    }
    Ok(IgnorePreview {
        path,
        diff: if extra.is_empty() {
            String::new()
        } else {
            format!("+{RULE}")
        },
        token,
    })
}
