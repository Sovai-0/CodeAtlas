//! Desktop memory edits use the same lock, staged writes and rollback as imports.
use super::*;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Change {
    Create { draft: Draft },
    Edit { key: String, draft: Draft },
    Archive { key: String },
    Restore { key: String },
    Delete { key: String, confirmed: bool },
}

#[derive(Deserialize)]
pub struct Draft {
    kind: String,
    title: String,
    summary: String,
    details: String,
    tags: Vec<String>,
    anchors: Vec<String>,
    #[serde(default)]
    refresh: bool,
}

fn note_key(entry: &MemoryEntry) -> String {
    format!("note:{}", entry.id)
}

fn rule_key(rule: &str, archived: bool, index: usize) -> String {
    format!("rule:{archived}:{index}:{}", blake3::hash(rule.as_bytes()))
}

// Only the first six active rules reach context. Preserve their relative order
// even when multiple archived rules are restored in a different order.
fn ordered_rules(c: &Conventions) -> Vec<(bool, String)> {
    let mut rules: Vec<_> = c.rules.iter().map(|s| (false, s.clone())).collect();
    for (i, text) in &c.archived_rules {
        rules.insert((*i).min(rules.len()), (true, text.clone()));
    }
    rules
}

fn token(root: &Path, state: &Snapshot) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(&(
        root,
        state,
        crate::memory::mode::load(root)?.epoch,
    ))?)
    .to_hex()
    .to_string())
}

fn view(root: &Path, state: &Snapshot, db: Option<&Connection>, conflict: bool) -> Result<Value> {
    let mut rows = vec![];
    for e in state.entries.iter().filter(|e| e.status != "deleted") {
        let mut anchors = vec![];
        for a in &e.anchors {
            let location = if let Some(db) = db {
                db.query_row("SELECT name,path,start_line,end_line FROM nodes WHERE id=?1 OR path=?1 ORDER BY (id=?1) DESC,(kind='file') DESC LIMIT 1",
                    [&a.target], |r| Ok(json!({"name":r.get::<_,String>(0)?, "path":r.get::<_,String>(1)?,
                    "start_line":r.get::<_,u32>(2)?, "end_line":r.get::<_,u32>(3)?}))).optional()?
            } else {
                None
            };
            anchors.push(json!({"target":a.target, "location":location}));
        }
        let stale = db.map(|d| check_stale_anchors(d, e)).unwrap_or_default();
        rows.push(
            json!({"key":note_key(e),"kind":e.kind,"title":e.title,"summary":e.summary,
            "details":e.details,"agent":e.agent,"updated":e.updated_at,"created":e.created_at,
            "tags":e.tags,"anchors":anchors,"stale":stale,"status":e.status}),
        );
    }
    let c = &state.conventions;
    for (i, (archived, rule)) in ordered_rules(c).into_iter().enumerate() {
        rows.push(
            json!({"key":rule_key(&rule,archived,i),"kind":"convention","title":"Convention",
            "summary":rule,"details":"","tags":[],"anchors":[],"stale":[],
            "status":if archived {"archived"} else {"active"}}),
        );
    }
    let token = token(root, state)?;
    Ok(
        json!({"token":token,"rows":rows,"conflict":conflict,"indexed":db.is_some(),
        "boundaries":c.architecture_boundaries,"patterns":c.preferred_patterns}),
    )
}

fn apply(state: &mut Snapshot, db: Option<&Connection>, change: Change) -> Result<()> {
    let key = match &change {
        Change::Create { .. } => None,
        Change::Delete {
            confirmed: false, ..
        } => bail!("Confirm permanent deletion"),
        Change::Edit { key, .. }
        | Change::Delete { key, .. }
        | Change::Archive { key }
        | Change::Restore { key } => Some(key),
    };
    let draft = match &change {
        Change::Create { draft } | Change::Edit { draft, .. } => Some(draft),
        _ => None,
    };
    if let Some(d) = draft {
        ensure!(!d.summary.trim().is_empty(), "Enter a summary");
        ensure!(
            d.kind == "convention"
                || KINDS.contains(&d.kind.as_str()) && !d.title.trim().is_empty(),
            "Enter a title and valid kind"
        );
    }
    if key.map_or_else(
        || draft.is_some_and(|d| d.kind == "convention"),
        |k| k.starts_with("rule:"),
    ) {
        let c = &mut state.conventions;
        let mut rules = ordered_rules(c);
        let i = if let Some(k) = key {
            rules
                .iter()
                .enumerate()
                .position(|(i, (a, v))| rule_key(v, *a, i) == *k)
                .context("Convention changed")?
        } else {
            rules.len()
        };
        let archived = rules.get(i).is_some_and(|r| r.0);
        match change {
            Change::Create { draft } | Change::Edit { draft, .. } => {
                ensure!(draft.kind == "convention", "Invalid rule kind");
                let text = draft.summary.trim().to_string();
                ensure!(
                    !rules
                        .iter()
                        .enumerate()
                        .any(|(j, (_, r))| j != i && *r == text),
                    "This rule already exists"
                );
                if i == rules.len() {
                    rules.push((false, text))
                } else {
                    rules[i].1 = text
                }
            }
            Change::Archive { .. } if !archived => rules[i].0 = true,
            Change::Restore { .. } if archived => {
                ensure!(!c.rules.contains(&rules[i].1), "Rule already active");
                rules[i].0 = false;
            }
            Change::Delete { .. } if archived => {
                rules.remove(i);
            }
            _ => bail!("Invalid convention status"),
        }
        c.rules.clear();
        c.archived_rules.clear();
        for (i, (archived, text)) in rules.into_iter().enumerate() {
            if archived {
                c.archived_rules.push((i, text))
            } else {
                c.rules.push(text)
            }
        }
        return Ok(());
    }
    let Some(key) = key else {
        let Change::Create { draft: d } = change else {
            unreachable!()
        };
        let entry = new_entry(
            &state.entries,
            db,
            &d.kind,
            RecordMemoryInput {
                kind: d.kind.clone(),
                title: d.title,
                summary: d.summary,
                details: d.details,
                anchors: d.anchors,
                tags: d.tags,
                agent: "Desktop".into(),
            },
        )?;
        state.entries.push(entry);
        return Ok(());
    };
    let i = state
        .entries
        .iter()
        .position(|e| note_key(e) == *key && e.status != "deleted")
        .context("Record no longer exists")?;
    let e = &mut state.entries[i];
    let original = e.clone();
    match change {
        Change::Edit { draft: d, .. } => {
            ensure!(e.kind == d.kind, "Cannot change record kind");
            e.title = d.title.trim().into();
            e.summary = d.summary.trim().into();
            e.details = d.details;
            e.tags = d.tags;
            // Text changes must not silently accept stale anchors.
            let mut anchors = vec![];
            for target in d.anchors {
                if let Some(old) = e.anchors.iter().find(|a| !d.refresh && a.target == target) {
                    anchors.push(old.clone());
                } else {
                    anchors.extend(snapshot_anchors(db, &[target]));
                }
            }
            e.anchors = anchors;
            if d.refresh {
                e.revision = index::last_change(db.context("Index first")?)?
                    .context("Index first")?
                    .revision;
            }
        }
        Change::Archive { .. } if e.status == "active" => e.status = "archived".into(),
        Change::Restore { .. } if e.status == "archived" => e.status = "active".into(),
        Change::Delete { .. } if e.status == "archived" => {
            state.entries.remove(i);
            return Ok(());
        }
        _ => bail!("Archive before deleting or refresh the list"),
    }
    if *e != original {
        touch(e);
    }
    Ok(())
}

pub fn open(root: &Path, edit: Option<(String, Change)>) -> Result<Value> {
    let root = project_root(root)?;
    validate_index_dir(&root)?;
    if !crate::has_index(&root) && !index_dir(&root).exists() {
        bail!("Index the project before opening memory");
    }
    let _guard = lock(&root)?;
    crate::memory::mode::require_enabled(&root)?;
    let before = Snapshot::local(&root)?;
    let db = crate::has_index(&root)
        .then(|| database(&root))
        .transpose()?;
    let Some((expected, change)) = edit else {
        return view(&root, &before, db.as_ref(), false);
    };
    if token(&root, &before)? != expected {
        return view(&root, &before, db.as_ref(), true);
    }
    let mut next = before.clone();
    apply(&mut next, db.as_ref(), change)?;
    next.entries.sort_by(|a, b| a.id.cmp(&b.id));
    let result = view(&root, &next, db.as_ref(), false)?;
    commit_edit(&root, &before, &next)?;
    Ok(result)
}
