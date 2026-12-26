use super::*;

pub(super) fn location(binary: &Path, home: &Path) -> Result<PathBuf> {
    ensure!(
        binary.is_file() && binary.is_absolute(),
        "CLI executable missing"
    );
    if cfg!(windows) {
        Ok(binary.parent().context("Missing CLI directory")?.to_owned())
    } else {
        Ok(home.join(".local/bin/codeatlas"))
    }
}

#[cfg(windows)]
fn isolated() -> Option<PathBuf> {
    env::var_os("CODEATLAS_HOME_DIR")
        .or_else(|| env::var_os("CODEATLAS_CONFIG_DIR"))
        .map(|p| PathBuf::from(p).join("isolated-user-path"))
}

// Preserve expandable variables, value type, order and empty entries.
// Pass data through the environment, never as PowerShell source.
#[cfg(windows)]
fn registry(change: Option<(&str, &str)>) -> Result<String> {
    use std::os::windows::process::CommandExt;
    let shell = PathBuf::from(env::var_os("SystemRoot").context("Missing SystemRoot")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut cmd = std::process::Command::new(shell);
    cmd.creation_flags(0x08000000).args(["-NoProfile","-NonInteractive","-Command",r#"
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$key=[Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment',($env:ATLAS_WRITE -eq 'yes'))
$raw=$key.GetValue('Path',$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$kind=if($null -eq $raw){'Missing'}else{$key.GetValueKind('Path').ToString()}
if($kind -notin @('String','ExpandString','Missing')){throw 'Unsupported type'}
$current=$kind+'|'+$raw
if($env:ATLAS_WRITE -eq 'yes'){
 if($current -cne $env:ATLAS_EXPECT){throw 'PATH changed'}
 $pair=$env:ATLAS_NEXT -split '\|',2
 if($pair[0] -eq 'Missing'){$key.DeleteValue('Path')}else{$key.SetValue('Path',$pair[1],[Microsoft.Win32.RegistryValueKind]$pair[0])}
}else{[Console]::Write($current)}
$key.Close()
"#]).env_remove("ATLAS_WRITE");
    if let Some((before, after)) = change {
        cmd.env("ATLAS_WRITE", "yes")
            .env("ATLAS_EXPECT", before)
            .env("ATLAS_NEXT", after);
    }
    let out = cmd.output()?;
    ensure!(
        out.status.success(),
        "Cannot access user PATH or PATH changed. Preview again."
    );
    Ok(String::from_utf8(out.stdout)?)
}

#[cfg(windows)]
pub(super) fn read(_: &Path) -> Result<Option<String>> {
    let s = if let Some(file) = isolated() {
        regular(&file)?.unwrap_or_else(|| "Missing|".into())
    } else {
        registry(None)?
    };
    Ok(Some(s))
}

#[cfg(unix)]
pub(super) fn read(path: &Path) -> Result<Option<String>> {
    regular_parents(path)?;
    match fs::read_link(path) {
        Ok(p) => Ok(Some(p.to_str().context("Non-UTF8 link")?.into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => bail!("Existing CLI file is not a symlink. Review manually."),
    }
}

fn dependency_check(binary: &Path) -> Result<()> {
    let home = user_home_dir().context("Missing home")?;
    for c in inspect_agent_clients(binary)? {
        let config = c.config.context("Missing client status")?;
        ensure!(
            !config.via_path
                && !matches!(
                    config.state,
                    ConfigState::Error | ConfigState::Conflict | ConfigState::Disabled
                ),
            "Review {} first. PATH dependency cannot be excluded.",
            c.label
        );
        if let Some(text) = regular(Path::new(&c.config_path))? {
            let parsed: Value = if text.trim().is_empty() {
                json!({})
            } else if c.id == "codex" {
                toml::from_str(&text)
                    .ok()
                    .context("Review TOML before removing PATH")?
            } else {
                serde_json::from_str(&text)
                    .ok()
                    .context("Review JSON before removing PATH")?
            };
            ensure!(
                !uses_path(&parsed, &home),
                "{} has a command depending on the CLI. Keep PATH.",
                c.label
            );
        }
    }
    Ok(())
}

fn uses_path(v: &Value, home: &Path) -> bool {
    match v {
        Value::Object(map) => map.iter().any(|(k, v)| {
            if k == "command" {
                let cmd = v.as_str().or_else(|| v.get(0)?.as_str()).unwrap_or("");
                if cmd.eq_ignore_ascii_case("codeatlas")
                    || cmd.eq_ignore_ascii_case("codeatlas.exe")
                    || Path::new(cmd) == home.join(".local/bin/codeatlas")
                {
                    return true;
                }
            }
            uses_path(v, home)
        }),
        Value::Array(items) => items.iter().any(|item| uses_path(item, home)),
        _ => false,
    }
}

pub(super) fn edit(
    binary: &Path,
    path: &Path,
    before: &str,
    prior: Option<&Receipt>,
    remove: bool,
) -> Result<Option<Edit>> {
    let entry = if cfg!(windows) { path } else { binary }
        .to_str()
        .context("Invalid CLI path")?;
    let mut receipt = Receipt {
        digest: hash(entry.as_bytes()),
        ..Default::default()
    };
    let next = if cfg!(windows) {
        ensure!(!entry.contains(';'), "Invalid PATH directory");
        let (kind, raw) = before.split_once('|').context("Invalid PATH type")?;
        let parts: Vec<_> = raw.split(';').collect();
        let matches = parts
            .iter()
            .filter(|s| norm_path_key(s) == norm_path_key(entry))
            .count();
        if remove {
            if matches == 0 {
                return Ok(None);
            }
            let old = prior.context(REVIEW)?;
            ensure!(matches == 1 && parts.contains(&entry), REVIEW);
            let rest = parts
                .into_iter()
                .filter(|s| *s != entry)
                .collect::<Vec<_>>()
                .join(";");
            if old.wrapper && rest.is_empty() {
                "Missing|".to_owned()
            } else {
                format!("{kind}|{rest}")
            }
        } else {
            if matches > 0 {
                return Ok(None);
            }
            receipt.wrapper = kind == "Missing";
            let kind = if receipt.wrapper {
                "ExpandString"
            } else {
                kind
            };
            let sep = if raw.is_empty() { "" } else { ";" };
            format!("{kind}|{raw}{sep}{entry}")
        }
    } else if remove {
        if before.is_empty() {
            return Ok(None);
        }
        ensure!(before == entry, REVIEW);
        String::new()
    } else {
        if before == entry {
            return Ok(None);
        }
        ensure!(
            before.is_empty(),
            "Existing link belongs to another installation."
        );
        entry.to_owned()
    };
    if remove {
        dependency_check(binary)?;
    }
    Ok(Some(Edit {
        next,
        fragment: entry.to_owned(),
        receipt,
    }))
}

#[cfg(windows)]
pub(super) fn write(_: &Path, before: &str, after: &str, _: bool) -> Result<()> {
    if let Some(file) = isolated() {
        ensure!(
            regular(&file)?.as_deref().unwrap_or("Missing|") == before,
            "PATH changed"
        );
        if after == "Missing|" {
            fs::remove_file(file)?;
        } else {
            write_regular_file(&file, after.as_bytes())?;
        }
    } else {
        registry(Some((before, after)))?;
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn write(path: &Path, before: &str, after: &str, remove: bool) -> Result<()> {
    let parent = path.parent().context("Missing CLI parent")?;
    fs::create_dir_all(parent)?;
    ensure!(
        read(path)?.as_deref().unwrap_or_default() == before,
        "Link changed"
    );
    if remove {
        fs::remove_file(path)?;
    } else {
        std::os::unix::fs::symlink(after, path)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn contains(dir: &Path) -> Result<bool> {
    let user = read(dir)?.unwrap_or_default();
    Ok(user
        .split_once('|')
        .context("Invalid PATH type")?
        .1
        .split(';')
        .any(|v| norm_path_key(v) == norm_path_key(&dir.display().to_string())))
}
