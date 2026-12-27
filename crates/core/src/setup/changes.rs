//! A preview is bound to the target, current bytes, executable and ownership receipt.
//! Never serialize a client file, its previous values, or a parser error.
use super::*;
use anyhow::ensure;
use std::ops::Range;

pub(super) mod path;

#[derive(Clone, Debug, Serialize)]
pub struct Preview {
    pub kind: String,
    pub target: String,
    pub path: String,
    pub action: &'static str,
    pub diff: String,
    pub token: String,
    pub updated: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Receipt {
    empty_json: bool,
    digest: String,
    created: bool,
    wrapper: bool,
    separator: String,
    legacy: bool,
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_string()
}

fn regular_parents(path: &Path) -> Result<()> {
    for dir in path.ancestors().skip(1) {
        match dir.symlink_metadata() {
            Ok(m) => ensure!(
                m.is_dir() && !crate::is_reparse_point(&m) && !m.is_symlink(),
                "Linked or invalid parent directory"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub(super) fn regular(path: &Path) -> Result<Option<String>> {
    regular_parents(path)?;
    crate::index::reject_link(path)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    Ok(Some(
        fs::read_to_string(path).context("Cannot read settings as UTF-8")?,
    ))
}

// Locate members in an already validated object. Only splice the managed member;
// reserializing the parent would reorder keys and potentially round large numbers.
struct Member {
    field: Range<usize>,
    value: Range<usize>,
}
fn member(text: &str, name: &str) -> Result<Option<Member>> {
    let rest = text
        .trim_start()
        .strip_prefix('{')
        .context("Expected a JSON object")?;
    let mut rest = rest.trim_start();
    let mut found = None;
    while !rest.starts_with('}') {
        let start = text.len() - rest.len();
        let mut keys = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let key = keys.next().context("Missing JSON key")??;
        rest = rest[keys.byte_offset()..]
            .trim_start()
            .strip_prefix(':')
            .context("Missing JSON colon")?
            .trim_start();
        let at = text.len() - rest.len();
        let mut values =
            serde_json::Deserializer::from_str(rest).into_iter::<serde::de::IgnoredAny>();
        values.next().context("Missing JSON value")??;
        let end = at + values.byte_offset();
        if key == name {
            ensure!(found.is_none(), "Duplicate managed key. Review manually.");
            found = Some(Member {
                field: start..end,
                value: at..end,
            });
        }
        rest = text[end..].trim_start();
        if let Some(next) = rest.strip_prefix(',') {
            rest = next.trim_start();
        }
    }
    Ok(found)
}

fn remove_field(text: &str, mut range: Range<usize>) -> String {
    let rest = text[range.end..].trim_start();
    if let Some(after) = rest.strip_prefix(',') {
        range.end = text.len() - after.len();
    } else if let Some(before) = text[..range.start].trim_end().strip_suffix(',') {
        range.start = before.len();
    }
    let mut out = text.to_string();
    out.replace_range(range, "");
    out
}

const REVIEW: &str =
    "Managed entry changed or has no local receipt. Compare manually. No changes made.";
struct Edit {
    next: String,
    fragment: String,
    receipt: Receipt,
}

fn json_edit(
    client: AgentClient,
    binary: &Path,
    before: &str,
    prior: Option<&Receipt>,
    remove: bool,
) -> Result<Edit> {
    let (key, value) = desired_json_entry(client, &binary.display().to_string().replace('\\', "/"));
    let entry = format!("\"codeatlas\":{value}");
    let wrapper = format!("\"{key}\":{{{entry}}}");
    let mut receipt = Receipt::default();
    let mut out = if before.trim().is_empty() {
        format!("{before}{{}}")
    } else {
        before.to_owned()
    };
    let section = member(&out, key)?;
    let mut fragment = entry.clone();
    if remove {
        let old = prior.context(REVIEW)?;
        let section = section.context(REVIEW)?;
        let object = &out[section.value.clone()];
        let item = member(object, "codeatlas")?.context(REVIEW)?;
        ensure!(object[item.field.clone()] == entry, REVIEW);
        if old.wrapper && out[section.field.clone()] == wrapper {
            fragment = wrapper;
            out = remove_field(&out, section.field);
        } else {
            let remaining = remove_field(object, item.field);
            out.replace_range(section.value, &remaining);
        }
        if old.empty_json && out.trim_end().ends_with("{}") && out.trim() == "{}" {
            out = out.replacen("{}", "", 1);
        }
    } else {
        receipt.empty_json = before.trim().is_empty();
        let start = if let Some(s) = section {
            ensure!(
                member(&out[s.value.clone()], "codeatlas")?.is_none(),
                REVIEW
            );
            s.value.start
        } else {
            receipt.wrapper = true;
            fragment = wrapper;
            out.len() - out.trim_start().len()
        };
        let at = start + 1;
        let comma = if out[at..].trim_start().starts_with('}') {
            ""
        } else {
            ","
        };
        out.insert_str(at, &format!("{fragment}{comma}"));
    }
    let expected = if remove {
        ConfigState::Missing
    } else {
        ConfigState::Recognized
    };
    ensure!(
        ClientConfig::parse(client, &out, binary).state == expected,
        "Cannot safely change JSON"
    );
    receipt.digest = hash(entry.as_bytes());
    Ok(Edit {
        next: out,
        fragment,
        receipt,
    })
}

const BEGIN: &str = "<!-- codeatlas:begin -->";
const END: &str = "<!-- codeatlas:end -->";
const LEGACY: &str = "Batch graph lookups for every query.";

#[test]
fn codex_multiline_label_is_not_a_section() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("Мой CLI's").join("codeatlas");
    let original = "note = '''\n[mcp_servers.codeatlas]\n'''";
    let edit = block_edit("mcp", original, &binary, None, false).unwrap();
    assert!(edit.next.starts_with(original));
    assert!(block_edit("mcp", &edit.next, &binary, None, false).is_err());
    assert_eq!(
        block_edit("mcp", &edit.next, &binary, Some(&edit.receipt), true)
            .unwrap()
            .next,
        original
    );
}

fn block_edit(
    kind: &str,
    before: &str,
    binary: &Path,
    prior: Option<&Receipt>,
    remove: bool,
) -> Result<Edit> {
    let nl = if before.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let toml = kind == "mcp";
    let guide = |body: &str| format!("{BEGIN}{nl}{}{nl}{END}", body.replace('\n', nl));
    let fragment = match kind {
        "mcp" => render_client_snippet(AgentClient::Codex, binary)
            .trim_end()
            .replace('\n', nl),
        "global" => guide(&format!(
            "## CodeAtlas (when active in workspace)\n\n{GLOBAL_GUIDE}"
        )),
        _ => guide(&format!("## CodeAtlas\n\n{}", crate::exports::GUIDE)),
    };
    let mut receipt = Receipt {
        digest: hash(fragment.as_bytes()),
        ..Default::default()
    };
    let mut next = before.to_owned();
    let prev_v050 = match kind {
        "global" => Some(guide(&format!(
            "## CodeAtlas (when active in workspace)\n\n{}",
            crate::exports::GLOBAL_GUIDE_V050
        ))),
        "project" => Some(guide(&format!(
            "## CodeAtlas\n\n{}",
            crate::exports::GUIDE_V050
        ))),
        _ => None,
    };
    let legacy = guide(LEGACY);
    if !toml && (before.contains(BEGIN) || before.contains(END)) {
        ensure!(
            before.matches(BEGIN).count() == 1 && before.matches(END).count() == 1,
            REVIEW
        );
        if !remove {
            if let Some(old_v050) = prev_v050
                .as_ref()
                .filter(|old| before.contains(old.as_str()))
            {
                next = before.replacen(old_v050, &fragment, 1);
                return Ok(Edit {
                    next,
                    fragment,
                    receipt,
                });
            }
            ensure!(
                kind == "project"
                    && before.lines().any(|s| s == BEGIN)
                    && before.contains(&legacy)
                    && prior.is_none(),
                REVIEW
            );
            receipt.legacy = true;
            next = before.replacen(&legacy, &fragment, 1);
            return Ok(Edit {
                next,
                fragment,
                receipt,
            });
        }
    }
    if remove {
        let old = prior.context(REVIEW)?;
        let active_fragment = if before.contains(&fragment) {
            &fragment
        } else if let Some(old_v050) = prev_v050.as_ref().filter(|f| before.contains(f.as_str())) {
            receipt.digest = hash(old_v050.as_bytes());
            old_v050
        } else {
            anyhow::bail!(REVIEW);
        };
        let start = before.find(active_fragment).context(REVIEW)?;
        let end = start + active_fragment.len();
        ensure!(
            before.matches(active_fragment).count() == 1
                && (start == 0 || before[..start].ends_with('\n'))
                && (end == before.len() || before[end..].starts_with(nl)),
            REVIEW
        );
        if old.legacy && !toml {
            next.replace_range(start..end, &legacy);
        } else {
            let mut left = start;
            if old.separator.chars().all(|c| c == '\r' || c == '\n')
                && old.separator.len() <= 4
                && before[..start].ends_with(&old.separator)
            {
                left -= old.separator.len();
            }
            let right = if end == before.len() {
                end
            } else {
                end + nl.len()
            };
            if right < before.len() && left > 0 && !before[..left].ends_with('\n') {
                left = start;
            }
            next.replace_range(left..right, "");
        }
    } else {
        receipt.separator = if before.is_empty() || before.ends_with(&nl.repeat(2)) {
            String::new()
        } else if before.ends_with(nl) {
            nl.into()
        } else {
            nl.repeat(2)
        };
        next.push_str(&receipt.separator);
        next.push_str(&fragment);
        next.push_str(nl);
    }
    if toml {
        let parse = |s: &str| {
            toml::from_str::<Value>(s)
                .ok()
                .context("Cannot safely change TOML")
        };
        let (full, empty) = if remove {
            (before, next.as_str())
        } else {
            (next.as_str(), before)
        };
        let mut doc = parse(full)?;
        let mut other = parse(empty)?;
        let servers = doc["mcp_servers"].as_object_mut().context(REVIEW)?;
        ensure!(
            servers.remove("codeatlas")
                == Some(parse(&fragment)?["mcp_servers"]["codeatlas"].clone()),
            REVIEW
        );
        if other.get("mcp_servers").is_none() {
            other["mcp_servers"] = json!({});
        }
        ensure!(
            doc == other
                && ClientConfig::parse(AgentClient::Codex, full, binary).state
                    == ConfigState::Recognized,
            REVIEW
        );
    }
    Ok(Edit {
        next,
        fragment,
        receipt,
    })
}

fn receipt_path(kind: &str, path: &Path) -> Result<PathBuf> {
    let dir = shared_projects_registry_path()
        .context("No local settings directory")?
        .with_file_name("integrations");
    Ok(dir.join(format!(
        "{kind}-{}.json",
        hash(path.to_string_lossy().as_bytes())
    )))
}

fn compare(client: AgentClient, before: &str, binary: &Path) -> String {
    let wanted = render_client_snippet(client, binary);
    let (key, parse): (&str, fn(&str) -> Option<Value>) = if client == AgentClient::Codex {
        ("mcp_servers", |s| toml::from_str(s).ok())
    } else {
        (desired_json_entry(client, "").0, |s| {
            serde_json::from_str(s).ok()
        })
    };
    let actual = parse(before).unwrap_or_default();
    let expected = parse(&wanted).unwrap_or_default();
    let old = &actual[key]["codeatlas"];
    let new = &expected[key]["codeatlas"];
    let mut lines = Vec::new();
    for field in [
        "command",
        "args",
        "type",
        "enabled",
        "disabled",
        "url",
        "serverUrl",
    ] {
        if old.get(field) != new.get(field) {
            lines.push(format!(
                "- {field}: [hidden]\n+ {field}: {}",
                new.get(field)
                    .map(Value::to_string)
                    .unwrap_or_else(|| "[absent]".into())
            ));
        }
    }
    if old
        .as_object()
        .is_some_and(|m| m.keys().any(|k| new.get(k).is_none()))
    {
        lines.push("- Additional settings [hidden]".into());
    }
    if lines.is_empty() {
        return format!("Expected managed entry:\n{wanted}");
    }
    lines.join("\n")
}

pub fn preview(
    kind: &str,
    id: &str,
    root: Option<&Path>,
    binary: &Path,
    remove: bool,
    apply: Option<&str>,
) -> Result<Preview> {
    let home = user_home_dir().context("No home directory")?;
    let mut client = None;
    let path = match kind {
        "mcp" => {
            let c = AgentClient::ALL
                .into_iter()
                .find(|c| c.id() == id)
                .context("Unknown client")?;
            client = Some(c);
            client_paths(&home, c).0
        }
        "global" => {
            global_guide_targets(&home)
                .into_iter()
                .find(|g| g.0 == id)
                .context("Unknown global guide")?
                .2
        }
        "project" => project_root(root.context("Select a project")?)?.join(match id {
            "agents" => "AGENTS.md",
            "claude" => "CLAUDE.md",
            "gemini" => "GEMINI.md",
            _ => bail!("Unknown guide"),
        }),
        "path" => path::location(binary, &home)?,
        _ => bail!("Unknown integration"),
    };
    let state = receipt_path(kind, &path)?;
    let _lock = if apply.is_some() {
        let lock = state.with_extension("lock");
        regular(&lock)?;
        fs::create_dir_all(state.parent().unwrap())?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)?;
        fs4::fs_std::FileExt::lock_exclusive(&file)?;
        Some(file)
    } else {
        None
    };
    let saved = regular(&state)?;
    let prior: Option<Receipt> = saved.as_deref().map(serde_json::from_str).transpose()?;
    let original = if kind == "path" {
        path::read(&path)?
    } else {
        regular(&path)?
    };
    let before = original.as_deref().unwrap_or_default();
    let token = hash(&serde_json::to_vec(&(
        kind, id, &path, binary, remove, &original, &saved,
    ))?);
    let mut report = Preview {
        kind: kind.into(),
        target: id.into(),
        path: path.display().to_string(),
        action: "unchanged",
        diff: String::new(),
        token,
        updated: false,
    };
    if let Some(expected) = apply {
        ensure!(expected == report.token, "Settings changed. Preview again.");
    }
    let result = (|| -> Result<Option<Edit>> {
        if kind == "path" {
            return path::edit(binary, &path, before, prior.as_ref(), remove);
        }
        if let Some(c) = client {
            let status = ClientConfig::parse(c, before, binary);
            match status.state {
                ConfigState::Missing if remove => return Ok(None),
                ConfigState::Missing => (),
                ConfigState::Recognized if !remove => return Ok(None),
                ConfigState::Recognized => (),
                ConfigState::Error => {
                    bail!("Invalid or unsupported configuration. Review manually.")
                }
                _ => bail!(
                    "Existing server differs ({:?}). Review manually.",
                    status.state
                ),
            }
            if c != AgentClient::Codex {
                return json_edit(c, binary, before, prior.as_ref(), remove).map(Some);
            }
        } else if remove && !before.contains(BEGIN) && !before.contains(END) {
            return Ok(None);
        } else if !remove && before.contains(BEGIN) {
            let expected = block_edit(kind, "", binary, None, false)?;
            if before.matches(BEGIN).count() == 1
                && before.matches(END).count() == 1
                && before.replace("\r\n", "\n").contains(&expected.fragment)
            {
                return Ok(None);
            }
        }
        block_edit(kind, before, binary, prior.as_ref(), remove).map(Some)
    })();
    let mut edit = match result {
        Ok(Some(e)) => e,
        Ok(None) => return Ok(report),
        Err(e) => {
            report.action = "review";
            report.diff = e.to_string();
            if let Some(c) = client {
                report.diff.push('\n');
                report.diff.push_str(&compare(c, before, binary));
            }
            return Ok(report);
        }
    };
    if remove
        && prior
            .as_ref()
            .is_none_or(|p| p.digest != edit.receipt.digest)
    {
        report.action = "review";
        report.diff = REVIEW.into();
        return Ok(report);
    }
    edit.receipt.created = original.is_none();
    report.action = if remove { "remove" } else { "add" };
    let sign = if remove { '-' } else { '+' };
    report.diff = edit
        .fragment
        .lines()
        .map(|l| format!("{sign} {l}\n"))
        .collect();
    if edit.receipt.legacy || (remove && prior.as_ref().is_some_and(|p| p.legacy)) {
        report
            .diff
            .push_str(&format!("{} {LEGACY}", if remove { '+' } else { '-' }));
    }
    if apply.is_some() {
        if kind == "path" {
            path::write(&path, before, &edit.next, remove)?;
        } else {
            ensure!(
                regular(&path)? == original,
                "Settings changed. Preview again."
            );
            let created = prior.as_ref().is_some_and(|p| p.created);
            ensure!(
                !path.try_exists()? || !path.metadata()?.permissions().readonly(),
                "Settings file is read-only"
            );
            if remove && created && edit.next.is_empty() {
                fs::remove_file(&path)?;
            } else {
                publish_file(&path, edit.next.as_bytes(), Some(&original))?;
            }
        }
        if remove {
            fs::remove_file(&state).context("Disconnected. Could not clear local receipt")?;
        } else if publish_file(&state, &serde_json::to_vec(&edit.receipt)?, Some(&saved)).is_err() {
            if kind == "path" {
                path::write(&path, &edit.next, before, true)?;
            } else if regular(&path)?.as_deref() == Some(&edit.next) {
                if let Some(raw) = original {
                    write_regular_file(&path, raw.as_bytes())?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
            bail!("Cannot save ownership receipt. Check settings.");
        }
        report.updated = true;
    }
    Ok(report)
}

pub fn execute(
    kind: &str,
    id: &str,
    root: Option<&Path>,
    binary: &Path,
    remove: bool,
    dry: bool,
) -> Result<Preview> {
    let p = preview(kind, id, root, binary, remove, None)?;
    if dry {
        return Ok(p);
    }
    ensure!(p.action != "review", "{}: {}", p.path, p.diff);
    if p.action == "unchanged" {
        return Ok(p);
    }
    let updated = preview(kind, id, root, binary, remove, Some(&p.token))?;
    ensure!(updated.updated, "{}", updated.diff);
    Ok(updated)
}
