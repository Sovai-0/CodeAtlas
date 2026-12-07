use crate::{frameworks::is_test_path, model::*};
use atlas_contract::{file_id, Analysis, Confidence, Edge, Node, Reference};
use std::collections::{BTreeMap, BTreeSet};

struct Lookup<'a> {
    files: &'a BTreeMap<String, Analysis>,
    nodes: BTreeMap<&'a str, &'a Node>,
    by_name: BTreeMap<String, Vec<&'a Node>>,
    by_stem: BTreeMap<&'a str, Vec<&'a str>>,
    resources: BTreeMap<String, Vec<&'a str>>,
    routes: Vec<&'a Node>,
    /// Barrel re-exports: `barrel_file -> Vec<(target_file, original_name, exported_alias)>`
    reexports: BTreeMap<String, Vec<(String, String, String)>>,
}

pub fn resolve(files: &BTreeMap<String, Analysis>) -> (Vec<Edge>, Vec<Reference>) {
    let mut lookup = Lookup {
        files,
        nodes: BTreeMap::new(),
        by_name: BTreeMap::new(),
        by_stem: BTreeMap::new(),
        resources: BTreeMap::new(),
        routes: Vec::new(),
        reexports: BTreeMap::new(),
    };
    for (path, analysis) in files {
        lookup.by_stem.entry(stem(path)).or_default().push(path);
        for node in &analysis.nodes {
            lookup.nodes.insert(&node.id, node);
            if node.kind != "file" {
                lookup
                    .by_name
                    .entry(node.name.to_lowercase())
                    .or_default()
                    .push(node);
            }
            if node.kind == "route" {
                lookup.routes.push(node);
            }
            for (key, prefix) in [("guid", "guid"), ("assembly", "assembly")] {
                if let Some(value) = node.metadata.get(key) {
                    let path = if key == "guid" {
                        path.strip_suffix(".meta")
                            .filter(|path| files.contains_key(*path))
                            .unwrap_or(path)
                    } else {
                        path
                    };
                    lookup
                        .resources
                        .entry(format!("{prefix}:{}", value.to_ascii_lowercase()))
                        .or_default()
                        .push(path);
                }
            }
        }
    }
    // Index barrel re-exports (`index.ts`, `__init__.py`, etc.) before resolving cross-file calls
    for (path, analysis) in files {
        for reference in &analysis.references {
            if reference.kind == "reexport" {
                let mut parts = reference.query.splitn(3, '|');
                if let (Some(module), Some(orig), Some(alias)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if let Some(target_file) = lookup.module(path, module, &analysis.language) {
                        lookup.reexports.entry(path.clone()).or_default().push((
                            target_file,
                            orig.to_string(),
                            alias.to_string(),
                        ));
                    }
                }
            }
        }
    }
    let mut edges = Vec::new();
    let mut unresolved = Vec::new();
    for (path, analysis) in files {
        let mut imported = BTreeSet::new();
        let mut bindings: BTreeMap<&str, Vec<(&str, String)>> = BTreeMap::new();
        for reference in &analysis.references {
            if reference.kind == KIND_IMPORT {
                if let Some(target) = lookup.module(path, &reference.query, &analysis.language) {
                    imported.insert(target);
                }
            }
            if reference.kind == "import_binding" {
                let mut parts = reference.query.splitn(3, '|');
                if let (Some(module), Some(name), Some(alias)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if let Some(target) = lookup.module(path, module, &analysis.language) {
                        bindings.entry(alias).or_default().push((name, target));
                    }
                }
            }
        }
        for reference in &analysis.references {
            if matches!(reference.kind.as_str(), "import_binding" | "reexport") {
                continue;
            }
            let resolved = match reference.kind.as_str() {
                KIND_IMPORT | KIND_ASSET => lookup
                    .module(path, &reference.query, &analysis.language)
                    .map(|target| {
                        (
                            file_id(&target),
                            if reference.query.starts_with("@/") {
                                Confidence::Inferred
                            } else {
                                Confidence::Resolved
                            },
                            "Static module or resource path",
                        )
                    }),
                KIND_API_CLIENT => lookup.api(&reference.query).map(|node| {
                    (
                        node.id.clone(),
                        Confidence::Inferred,
                        "Literal API endpoint matches one indexed handler",
                    )
                }),
                KIND_DATABASE | KIND_DATAFLOW => unique(
                    lookup
                        .by_name
                        .get(&reference.query.to_lowercase())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|node| matches!(node.kind.as_str(), "model" | "table")),
                )
                .map(|node| {
                    (
                        node.id.clone(),
                        Confidence::Inferred,
                        "Literal table or model name",
                    )
                }),
                "result_flow" => {
                    let mut call = reference.clone();
                    call.kind = KIND_CALL.into();
                    if let Some(producer) = lookup.symbol(path, &call, &imported, &bindings) {
                        if producer.id != reference.source {
                            edges.push(Edge {
                                source: producer.id.clone(),
                                target: reference.source.clone(),
                                kind: KIND_DATAFLOW.into(),
                                confidence: Confidence::Resolved,
                                evidence: reference.evidence.clone(),
                                reason: "Call result is returned or assigned in this symbol".into(),
                                operation: None,
                            });
                        }
                    }
                    continue;
                }
                _ => lookup
                    .symbol(path, reference, &imported, &bindings)
                    .map(|node| {
                        (
                            node.id.clone(),
                            Confidence::Resolved,
                            "Name resolved in local scope or imported module",
                        )
                    })
                    .or_else(|| {
                        if reference.kind == KIND_REFERENCES {
                            lookup
                                .module(path, &reference.query, &analysis.language)
                                .map(|target| {
                                    (
                                        file_id(&target),
                                        Confidence::Resolved,
                                        "Project-relative resource path",
                                    )
                                })
                        } else {
                            None
                        }
                    }),
            };
            if let Some((target, confidence, reason)) = resolved
                .filter(|(target, _, _)| target != &reference.source || reference.kind == KIND_CALL)
            {
                if is_test_path(path)
                    && matches!(
                        reference.kind.as_str(),
                        KIND_CALL | KIND_IMPORT | KIND_REFERENCES
                    )
                {
                    let tested = lookup
                        .nodes
                        .get(target.as_str())
                        .is_some_and(|node| !is_test_path(&node.span.path));
                    if tested {
                        edges.push(edge(
                            reference,
                            target.clone(),
                            "test",
                            Confidence::Inferred,
                            "Reference from an indexed test file",
                        ));
                    }
                }
                edges.push(edge(reference, target, &reference.kind, confidence, reason));
            } else {
                unresolved.push(reference.clone());
            }
        }
    }
    (edges, unresolved)
}

impl<'a> Lookup<'a> {
    fn module(&self, path: &str, raw: &str, language: &str) -> Option<String> {
        let raw = raw.trim().trim_matches(['"', '\'']).replace('\\', "/");
        if raw.starts_with("guid:") || raw.starts_with("assembly:") {
            return unique(
                self.resources
                    .get(&raw.to_ascii_lowercase())
                    .into_iter()
                    .flatten()
                    .copied(),
            )
            .map(str::to_owned);
        }
        if raw.contains("://") && !raw.starts_with("res://")
            || raw.starts_with('#') && !raw.starts_with("#/")
        {
            return None;
        }
        let parent = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let relative = |base: &str, child: &str| {
            if base.is_empty() {
                normalize_logical_path(child)
            } else {
                normalize_logical_path(&format!("{base}/{child}"))
            }
        };
        let mut candidates = Vec::new();
        if let Some(resource) = raw.strip_prefix("res://") {
            let mut base = parent;
            loop {
                let marker = relative(base, "project.godot");
                if self.files.contains_key(&marker) || base.is_empty() {
                    candidates.push(relative(base, resource));
                    break;
                }
                base = base.rsplit_once('/').map_or("", |(dir, _)| dir);
            }
        } else if let Some(rest) = raw.strip_prefix("@/").or_else(|| raw.strip_prefix("~/")) {
            candidates.extend([format!("src/{rest}"), rest.to_owned()]);
        } else if language == "Python" && raw.starts_with('.') {
            let dots = raw.bytes().take_while(|&c| c == b'.').count();
            let mut base = parent;
            for _ in 1..dots {
                base = base.rsplit_once('/').map_or("", |(dir, _)| dir);
            }
            candidates.push(relative(base, &raw[dots..].replace('.', "/")));
        } else if raw.starts_with("./") || raw.starts_with("../") {
            candidates.push(relative(parent, &raw));
        } else if raw.starts_with('/') {
            candidates.extend([
                raw.trim_start_matches('/').to_owned(),
                format!("public{raw}"),
            ]);
        } else if language == "Rust" && raw.contains("::") {
            let converted = raw
                .trim_start_matches("crate::")
                .trim_start_matches("self::")
                .replace("::", "/");
            let module = converted
                .rsplit_once('/')
                .map_or(converted.as_str(), |(module, _)| module);
            candidates.extend([format!("src/{module}"), relative(parent, module)]);
        } else if matches!(language, "Python" | "Java" | "Kotlin" | "C#" | "Lua")
            && !raw.contains('/')
            && raw.contains('.')
        {
            let as_path = raw.trim_end_matches(".*").replace('.', "/");
            candidates.extend([
                as_path.clone(),
                format!("src/{as_path}"),
                relative(parent, &as_path),
            ]);
            if matches!(language, "Java" | "Kotlin") {
                let last = as_path.rsplit('/').next().unwrap_or_default();
                if let Some(files) = self.by_stem.get(last) {
                    for candidate in files {
                        let package_path = candidate
                            .rsplit_once('.')
                            .map_or(*candidate, |(stem, _)| stem);
                        if package_path.ends_with(&as_path) {
                            candidates.push((*candidate).to_owned());
                        }
                    }
                }
            }
        } else {
            candidates.extend([relative(parent, &raw), raw.to_owned()]);
            if language == "Python" {
                candidates.push(format!("src/{raw}"));
            }
        }
        let mut hits = BTreeSet::new();
        for base in candidates {
            if base.starts_with("../") || base == ".." {
                continue;
            }
            if self.files.contains_key(&base) {
                hits.insert(base);
                continue;
            }
            let extensions: &[&str] = match language {
                "Python" => &["py", "pyi"],
                "Rust" => &["rs"],
                "Java" | "Kotlin" => &["java", "kt"],
                "Lua" => &["lua"],
                "C#" => &["cs"],
                "C" | "C++" => &["h", "hpp", "c", "cpp"],
                _ => &[
                    "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "json", "css", "md",
                ],
            };
            for ext in extensions {
                for candidate in [
                    format!("{base}.{ext}"),
                    format!("{base}/index.{ext}"),
                    format!("{base}/__init__.{ext}"),
                    format!("{base}/mod.{ext}"),
                ] {
                    if self.files.contains_key(&candidate) {
                        hits.insert(candidate);
                    }
                }
            }
        }
        unique(hits)
    }

    fn symbol(
        &self,
        path: &str,
        reference: &Reference,
        imported: &BTreeSet<String>,
        bindings: &BTreeMap<&str, Vec<(&str, String)>>,
    ) -> Option<&'a Node> {
        let (prefix, tail) = reference
            .query
            .rsplit_once('.')
            .map_or(("", reference.query.as_str()), |(prefix, tail)| {
                (prefix, tail)
            });
        let kind = reference.kind.as_str();
        let compatible = |node: &&Node| symbol_matches_kind(&node.kind, kind);
        let candidates = self
            .by_name
            .get(&tail.to_lowercase())
            .into_iter()
            .flatten()
            .copied()
            .filter(compatible);
        let source = self.nodes.get(reference.source.as_str());
        let enclosing = source
            .and_then(|node| node.metadata.get("qualified_name"))
            .and_then(|name| name.rsplit_once('.'))
            .map(|(owner, _)| owner);
        let local = candidates.clone().filter(|node| {
            if node.span.path != path || node.name != tail {
                return false;
            }
            let qualified = node
                .metadata
                .get("qualified_name")
                .map_or(node.name.as_str(), String::as_str);
            match prefix {
                "self" | "this" | "Self" => enclosing.is_some_and(|owner| {
                    qualified
                        .strip_prefix(owner)
                        .is_some_and(|rest| rest == format!(".{tail}"))
                }),
                "" => {
                    !qualified.contains('.')
                        || enclosing
                            .is_some_and(|owner| qualified.starts_with(&format!("{owner}.")))
                }
                other => qualified == format!("{other}.{tail}"),
            }
        });
        let local_matches = local.collect::<Vec<_>>();
        if !local_matches.is_empty() {
            return unique(local_matches);
        }
        let lookup = if prefix.is_empty() { tail } else { prefix };
        if let Some(imports) = bindings.get(lookup) {
            let mut matches = Vec::new();
            for (imported_name, file) in imports {
                let expected = if *imported_name == "*" && !prefix.is_empty() {
                    tail
                } else {
                    imported_name
                };
                let default = expected == "default";
                let mut module_candidates =
                    self.find_in_module_or_reexports(file, expected, tail, default, kind, 0);
                matches.append(&mut module_candidates);
            }
            return unique(matches);
        }
        if prefix.is_empty() && !imported.is_empty() {
            return unique(candidates.filter(|node| {
                node.name == tail
                    && imported.contains(&node.span.path)
                    && !node
                        .metadata
                        .get("qualified_name")
                        .is_some_and(|name| name.contains('.'))
            }));
        }
        if !prefix.is_empty() && matches!(kind, "references" | "entry_point") {
            return unique(candidates.filter(|node| {
                node.name == tail
                    && node
                        .span
                        .path
                        .replace('/', ".")
                        .rsplit_once('.')
                        .is_some_and(|(path, _)| path.ends_with(&reference.query))
            }));
        }
        None
    }

    fn api(&self, query: &str) -> Option<&'a Node> {
        if let Some(command) = query.strip_prefix("tauri:") {
            return unique(
                self.by_name
                    .get(&command.to_lowercase())
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|node| node.metadata.contains_key("tauri_command")),
            );
        }
        let (method, path) = query.split_once(' ').unwrap_or(("ANY", query));
        let path = path.split(['?', '#']).next().unwrap_or(path);
        if !path.starts_with('/') {
            return None;
        }
        let routes = self
            .routes
            .iter()
            .copied()
            .filter(|node| {
                let Some(route_path) = node.metadata.get("route_path") else {
                    return false;
                };
                if method != "ANY"
                    && node
                        .metadata
                        .get("method")
                        .is_some_and(|verb| verb != method)
                {
                    return false;
                }
                route_matches(route_path, path)
            })
            .collect::<Vec<_>>();
        if let Some(exact) = unique(
            routes
                .iter()
                .copied()
                .filter(|node| node.metadata.get("route_path").is_some_and(|p| p == path)),
        ) {
            return Some(exact);
        }
        unique(routes)
    }

    fn find_in_module_or_reexports(
        &self,
        file: &str,
        expected: &str,
        tail: &str,
        default: bool,
        edge_kind: &str,
        depth: usize,
    ) -> Vec<&'a Node> {
        if depth > 3 {
            return Vec::new();
        }
        let mut found = Vec::new();
        if let Some(module) = self.files.get(file) {
            found.extend(
                module
                    .nodes
                    .iter()
                    .filter(|node| symbol_matches_kind(&node.kind, edge_kind))
                    .filter(|node| {
                        if default {
                            node.metadata.contains_key("default_export")
                        } else {
                            node.name == expected
                        }
                    }),
            );
            if default && found.is_empty() {
                found.extend(
                    module
                        .nodes
                        .iter()
                        .filter(|node| symbol_matches_kind(&node.kind, edge_kind))
                        .filter(|node| node.name == tail && node.metadata.contains_key("exported")),
                );
            }
        }
        if found.is_empty() {
            if let Some(reexports) = self.reexports.get(file) {
                for (target_file, orig, alias) in reexports {
                    if target_file == file {
                        continue;
                    }
                    if alias == expected {
                        let next_expected = if orig == "*" { expected } else { orig.as_str() };
                        found.extend(self.find_in_module_or_reexports(
                            target_file,
                            next_expected,
                            tail,
                            next_expected == "default",
                            edge_kind,
                            depth + 1,
                        ));
                    } else if alias == "*" && !default {
                        found.extend(self.find_in_module_or_reexports(
                            target_file,
                            expected,
                            tail,
                            false,
                            edge_kind,
                            depth + 1,
                        ));
                    }
                }
            }
        }
        found
    }
}

fn route_matches(pattern: &str, path: &str) -> bool {
    let mut actual = path.trim_matches('/').split('/');
    for part in pattern.trim_matches('/').split('/') {
        if part.starts_with("[...") || part.starts_with("[[...") {
            return part.starts_with("[[...") || actual.next().is_some_and(|part| !part.is_empty());
        }
        let Some(segment) = actual.next() else {
            return false;
        };
        if part != segment
            && !((part.starts_with('[') || part.starts_with(':') || part.starts_with('{'))
                && !segment.is_empty())
        {
            return false;
        }
    }
    actual.next().is_none()
}

fn edge(
    reference: &Reference,
    target: String,
    kind: &str,
    confidence: Confidence,
    reason: &str,
) -> Edge {
    Edge {
        source: reference.source.clone(),
        target,
        kind: kind.into(),
        confidence,
        evidence: reference.evidence.clone(),
        reason: reason.into(),
        operation: reference.operation,
    }
}

fn stem(path: &str) -> &str {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    leaf.rsplit_once('.').map_or(leaf, |(stem, _)| stem)
}

fn unique<T>(values: impl IntoIterator<Item = T>) -> Option<T> {
    let mut values = values.into_iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}
