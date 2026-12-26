use super::{exact_target_is_explicit, has_direct_evidence, RankedCandidate};

// Work only with the already loaded source and ranked symbols. Never move an
// exact symbol lookup to a different definition or replace a chain witness.
pub(super) fn navigation_window(
    source: &str,
    candidates: &[RankedCandidate],
    query: &str,
    start: u32,
    end: u32,
) -> Option<(u32, u32)> {
    let first = candidates.first()?;
    let span = &first.node.span;
    let line = first.evidence_line;
    if exact_target_is_explicit(candidates) || first.node.language != "Rust" {
        return None;
    }

    // A literal variant hit inside a long function can point at a complete
    // match arm. Keep the original window if its end isn't unambiguous.
    let literal = !first.reason.split('+').any(|signal| signal == "event");
    if line > span.start_line
        && line <= end.min(span.end_line)
        && (!literal || span.end_line - span.start_line > 80)
    {
        return event_arm(
            source,
            literal.then_some(query),
            line,
            end.min(span.end_line),
        );
    }
    if line != span.start_line || has_direct_evidence(first) || first.node.kind != "function" {
        return None;
    }
    if first.node.name.starts_with("default_")
        && asks_default(&query.to_lowercase())
        && span.end_line.saturating_sub(line) <= 3
    {
        return Some((line, span.end_line));
    }
    if first.node.name.starts_with("set_")
        && candidates
            .get(1)
            .is_some_and(|c| c.node.name.starts_with("default_"))
    {
        return setter_write(source, &candidates[1], first, query, 24);
    }
    if span.end_line > end {
        late_guard(source, first, start, end)
    } else {
        candidates
            .iter()
            .skip(1)
            .find_map(|setter| setter_write(source, first, setter, query, end - start))
    }
}

fn event_arm(source: &str, query: Option<&str>, line: u32, end: u32) -> Option<(u32, u32)> {
    let mut lines = source
        .lines()
        .skip(line as usize - 1)
        .take((end - line + 1) as usize);
    let head = lines.next()?;
    let (pattern, body) = head.trim().split_once("=>")?;
    let variant = pattern.split([' ', '(', '{']).next()?.rsplit("::").next()?;
    if body.trim() != "{" || query.is_some_and(|q| variant != q.trim()) || !pattern.contains("::") {
        return None;
    }
    let indent = head.len() - head.trim_start().len();
    for (offset, text) in lines.enumerate() {
        if text.trim().is_empty() || text.len() - text.trim_start().len() > indent {
            continue;
        }
        return matches!(text.trim(), "}" | "},").then_some((line, line + offset as u32 + 1));
    }
    None
}

fn late_guard(source: &str, first: &RankedCandidate, start: u32, end: u32) -> Option<(u32, u32)> {
    let span = &first.node.span;
    let line = span.start_line;
    // A single boolean parameter guarding a late branch is more useful
    // than the preamble. The signature remains in [focus].
    let signature = first.node.metadata.get("signature")?;
    let params = signature.split_once('(')?.1.split_once(')')?.0;
    let mut flags = params.split(',').filter_map(|param| {
        let (name, ty) = param.trim().split_once(':')?;
        matches!(ty.trim(), "bool" | "Option<bool>").then_some(name.trim())
    });
    let flag = flags.next()?;
    if flags.next().is_some() {
        return None;
    }
    let mut guards = source
        .lines()
        .enumerate()
        .take(span.end_line as usize)
        .skip(line as usize)
        .filter_map(|(i, text)| {
            let condition = text
                .trim_start()
                .strip_prefix("if ")?
                .trim_start_matches('!');
            let name = condition
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()?;
            (name == flag).then_some(i as u32 + 1)
        });
    let guard = guards.next()?;
    if guard <= end || guards.next().is_some() {
        return None;
    }
    let begin = guard.saturating_sub(line - start).max(line);
    // Don't exchange the preamble for a cut-off branch.
    (span.end_line - begin <= end - start).then_some((begin, span.end_line))
}

pub(in crate::query) fn asks_default(intent: &str) -> bool {
    intent.contains("default") || intent.contains("умолчани")
}

pub(in crate::query) fn asks_toggle(intent: &str) -> bool {
    [
        "disable",
        "enable",
        "toggle",
        "turn off",
        "turn on",
        "отключ",
        "выключ",
        "включ",
        "переключ",
    ]
    .iter()
    .any(|word| intent.contains(word))
        && !asks_default(intent)
}

pub(in crate::query) fn setter_write(
    source: &str,
    first: &RankedCandidate,
    setter: &RankedCandidate,
    query: &str,
    extent: u32,
) -> Option<(u32, u32)> {
    let span = &first.node.span;
    let field = first.node.name.strip_prefix("default_")?;
    if span.end_line.saturating_sub(span.start_line) > 3 {
        return None;
    }
    if setter.node.span.path != span.path
        || setter.node.kind != "function"
        || setter.node.name.strip_prefix("set_") != Some(field)
        || !asks_toggle(&query.to_lowercase())
    {
        return None;
    }
    let target = &setter.node.span;
    let body: Vec<_> = source
        .lines()
        .take(target.end_line as usize)
        .skip(target.start_line.saturating_sub(1) as usize)
        .collect();
    let field = format!(".{field}");
    let (offset, value) = body.iter().enumerate().rev().find_map(|(i, text)| {
        let (lhs, rhs) = text.trim().strip_suffix(';')?.split_once(" = ")?;
        (lhs.ends_with(&field)
            && !lhs.contains('/')
            && !rhs.is_empty()
            && rhs.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then_some((i, rhs))
    })?;
    let store = format!(".store({value},");
    let last = body
        .iter()
        .enumerate()
        .skip(offset + 1)
        .find(|(_, text)| !text.trim_start().starts_with("//") && text.contains(&store))
        .map_or(offset, |(i, _)| i);
    let begin = body[..offset]
        .iter()
        .rposition(|s| s.trim().is_empty())
        .map_or(0, |i| i + 1);
    if last - begin > extent as usize {
        return None;
    }
    Some((
        target.start_line + begin as u32,
        target.start_line + last as u32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlas_contract::{Node, Span};

    fn candidate(name: &str, start: u32, end: u32) -> RankedCandidate {
        RankedCandidate {
            node: Node {
                name: name.into(),
                kind: "function".into(),
                language: "Rust".into(),
                span: Span {
                    path: "settings.rs".into(),
                    start_line: start,
                    end_line: end,
                },
                ..Default::default()
            },
            reason: "sem".into(),
            score: 1.,
            evidence_line: start,
            lexical_terms: 0,
        }
    }

    #[test]
    fn navigation_window_requires_a_local_write_and_action_intent() {
        let source="fn default_sync() -> bool { true }\nfn set_sync(active: bool) {\n\n    cfg.sync = active;\n    flush();\n    state.store(active, Release);\n    // cfg.sync = ignored;\n}";
        let mut hits = [candidate("default_sync", 1, 1), candidate("set_sync", 2, 8)];
        let read = |hits: &[RankedCandidate], q| navigation_window(source, hits, q, 1, 8);
        assert_eq!(read(&hits, "disable sync"), Some((4, 6)));
        assert_eq!(read(&hits, "как отключить синхронизацию"), Some((4, 6)));
        assert_eq!(read(&hits, "is sync enabled by default"), Some((1, 1)));
        assert_eq!(read(&hits[..1], "disable sync"), None);
        hits[1].node.span.path = "other.rs".into();
        assert_eq!(read(&hits, "disable sync"), None);
    }

    #[test]
    fn navigation_window_keeps_the_guard_and_its_effect_together() {
        let source=format!("fn reset(clear: bool) -> bool {{\n{}    if clear {{\n        erase();\n    }}\n    clear\n}}","    prepare();\n".repeat(30));
        let mut hit = candidate("reset", 1, source.lines().count() as u32);
        hit.node
            .metadata
            .insert("signature".into(), source.lines().next().unwrap().into());
        let read = |text: &str, hit: &RankedCandidate| {
            navigation_window(text, std::slice::from_ref(hit), "reset safely", 1, 25)
        };
        let (a, b) = read(&source, &hit).unwrap();
        let body = source
            .lines()
            .take(b as usize)
            .skip(a as usize - 1)
            .collect::<String>();
        assert!(body.contains("if clear") && body.contains("erase();"));
        assert_eq!(
            read(
                &source.replacen("prepare();", "if clear { return false; }", 1),
                &hit
            ),
            None
        );
        hit.reason = "exact_symbol".into();
        assert_eq!(read(&source, &hit), None);
    }
}
