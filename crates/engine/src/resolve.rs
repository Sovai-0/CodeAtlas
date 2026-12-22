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
    /// Cargo workspace crates: `crate_ident -> crate_entry_file` (e.g. `atlas_core -> crates/core/src/lib.rs`)
    rust_crates: BTreeMap<String, String>,
    /// TypeScript/JS path aliases: `(config_dir, alias_prefix, target_prefix)`
    ts_paths: Vec<(String, String, String)>,
    /// Go modules from `go.mod`: `(mod_dir, module_path)`
    go_modules: Vec<(String, String)>,
    /// Go package directories: `dir -> Vec<go_file_path>`
    go_pkg_dirs: BTreeMap<String, Vec<String>>,
    /// Exact basename lookup for scripts/systemd units: `basename_lower -> Vec<path>`
    by_basename: BTreeMap<String, Vec<&'a str>>,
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
        rust_crates: BTreeMap::new(),
        ts_paths: Vec::new(),
        go_modules: Vec::new(),
        go_pkg_dirs: BTreeMap::new(),
        by_basename: BTreeMap::new(),
    };
    for (path, analysis) in files {
        lookup.by_stem.entry(stem(path)).or_default().push(path);
        let leaf = path.rsplit('/').next().unwrap_or(path);
        lookup
            .by_basename
            .entry(leaf.to_ascii_lowercase())
            .or_default()
            .push(path);
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        if analysis.language == "Go" {
            lookup
                .go_pkg_dirs
                .entry(dir.to_string())
                .or_default()
                .push(path.clone());
        }
        if let Some(file_node) = analysis.nodes.first() {
            if let Some(go_mod) = file_node.metadata.get("go_module") {
                lookup
                    .go_modules
                    .push((dir.to_string(), go_mod.trim().to_string()));
            }
            if let Some(crate_ident) = file_node.metadata.get("rust_crate") {
                for entry_rel in ["src/lib.rs", "src/main.rs", "lib.rs", "main.rs"] {
                    let candidate = if dir.is_empty() {
                        entry_rel.to_string()
                    } else {
                        format!("{dir}/{entry_rel}")
                    };
                    if files.contains_key(&candidate) {
                        lookup.rust_crates.insert(crate_ident.clone(), candidate);
                        break;
                    }
                }
            }
            if let Some(raw_paths) = file_node.metadata.get("ts_paths") {
                for pair in raw_paths.split(';') {
                    if let Some((alias, target)) = pair.split_once("=>") {
                        let resolved_target = if dir.is_empty() {
                            target.to_string()
                        } else if target.is_empty() {
                            format!("{dir}/")
                        } else {
                            format!("{dir}/{target}")
                        };
                        lookup.ts_paths.push((
                            dir.to_string(),
                            alias.to_string(),
                            normalize_logical_path(&resolved_target),
                        ));
                    }
                }
            }
        }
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
                if analysis.language == "Go" {
                    for target in lookup.go_package_files(&reference.query) {
                        imported.insert(target);
                    }
                } else if let Some(target) =
                    lookup.module(path, &reference.query, &analysis.language)
                {
                    imported.insert(target);
                }
            }
            if reference.kind == "import_binding" {
                let mut parts = reference.query.splitn(3, '|');
                if let (Some(module), Some(name), Some(alias)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    if analysis.language == "Go" {
                        for target in lookup.go_package_files(module) {
                            bindings.entry(alias).or_default().push((name, target));
                        }
                    } else if let Some(target) = lookup.module(path, module, &analysis.language) {
                        bindings.entry(alias).or_default().push((name, target));
                    }
                }
            }
        }
        for reference in &analysis.references {
            if matches!(reference.kind.as_str(), "import_binding" | "reexport") {
                continue;
            }
            if analysis.language == "Go" && reference.kind == KIND_IMPORT {
                let targets = lookup.go_package_files(&reference.query);
                if !targets.is_empty() {
                    for target in targets {
                        if target != *path {
                            edges.push(edge(
                                reference,
                                file_id(&target),
                                KIND_IMPORT,
                                Confidence::Resolved,
                                "Go module package import",
                            ));
                        }
                    }
                    continue;
                }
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
                KIND_API_CLIENT => {
                    let api_nodes = lookup.api_targets(&reference.query);
                    if !api_nodes.is_empty() {
                        for node in api_nodes {
                            edges.push(edge(
                                reference,
                                node.id.clone(),
                                KIND_API_CLIENT,
                                Confidence::Inferred,
                                "API endpoint or template matches indexed route handler",
                            ));
                        }
                        continue;
                    }
                    None
                }
                "typed_call" => {
                    if let Some(target_node) =
                        lookup.typed_method(path, &reference.query, &imported)
                    {
                        if target_node.id != reference.source {
                            edges.push(edge(
                                reference,
                                target_node.id.clone(),
                                KIND_CALL,
                                Confidence::Inferred,
                                "Method call on typed receiver",
                            ));
                        }
                    }
                    continue;
                }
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
        let mut matched_ts_alias = false;
        if matches!(language, "JavaScript" | "TypeScript" | "TSX") {
            // Match most specific tsconfig directory first
            let mut best_aliases: Vec<&(String, String, String)> = self
                .ts_paths
                .iter()
                .filter(|(cfg_dir, alias, _)| {
                    (cfg_dir.is_empty()
                        || path == cfg_dir.as_str()
                        || path.starts_with(&format!("{cfg_dir}/")))
                        && raw.starts_with(alias.as_str())
                })
                .collect();
            best_aliases.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(b.1.len().cmp(&a.1.len())));
            for (_, alias, target_base) in best_aliases {
                if let Some(rest) = raw.strip_prefix(alias.as_str()) {
                    let rest = rest.trim_start_matches('/');
                    let joined = if rest.is_empty() {
                        target_base.clone()
                    } else {
                        normalize_logical_path(&format!("{target_base}/{rest}"))
                    };
                    candidates.push(joined);
                    matched_ts_alias = true;
                }
            }
        }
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
        } else if matched_ts_alias {
            // Already pushed tsconfig path candidates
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
        } else if language == "Rust" {
            let crate_src = self.rust_crate_src_dir(path);
            if let Some(rest) = raw.strip_prefix("crate::") {
                let sub = rest.replace("::", "/");
                candidates.push(relative(&crate_src, &sub));
            } else if let Some(rest) = raw.strip_prefix("super::") {
                let up = parent.rsplit_once('/').map_or("", |(d, _)| d);
                let sub = rest.replace("::", "/");
                candidates.push(relative(up, &sub));
            } else if let Some(rest) = raw.strip_prefix("self::") {
                let sub = rest.replace("::", "/");
                candidates.push(relative(parent, &sub));
            } else {
                let first_seg = raw.split("::").next().unwrap_or(&raw);
                if let Some(entry_file) = self.rust_crates.get(first_seg) {
                    if raw == first_seg {
                        candidates.push(entry_file.clone());
                    } else if let Some((_, rest)) = raw.split_once("::") {
                        let ext_src = entry_file.rsplit_once('/').map_or("", |(d, _)| d);
                        candidates.push(relative(ext_src, &rest.replace("::", "/")));
                        candidates.push(entry_file.clone());
                    }
                }
                let sub = raw.replace("::", "/");
                candidates.push(relative(parent, &sub));
                let stem_name = stem(path);
                if !matches!(stem_name, "lib" | "main" | "mod") {
                    candidates.push(relative(&relative(parent, stem_name), &sub));
                }
                candidates.push(relative(&crate_src, &sub));
            }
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
                "HLSL" | "GLSL" => &[
                    "hlsl", "hlsli", "fx", "ush", "usf", "glsl", "vert", "frag", "vsh", "fsh",
                    "comp", "shader", "h",
                ],
                "Shell" => &["sh", "bash", "zsh"],
                "PowerShell" => &["ps1", "psm1", "psd1"],
                "Go" => &["go"],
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
        if let Some(exact) = unique(hits) {
            return Some(exact);
        }
        // Fallback for Systemd units (`foo@bar.service` -> `deploy/foo@.service`, `ExecStart=/usr/.../control.sh` -> `deploy/control.sh`)
        // and DevOps script references when the basename uniquely matches a repository file.
        if matches!(
            language,
            "Systemd" | "Dockerfile" | "Shell" | "PowerShell" | "Batch"
        ) {
            let leaf = raw.rsplit('/').next().unwrap_or(&raw).to_ascii_lowercase();
            if !leaf.is_empty() {
                if let Some(found) = self
                    .by_basename
                    .get(&leaf)
                    .and_then(|list| unique(list.iter().copied()))
                {
                    return Some(found.to_owned());
                }
                // Systemd template unit `personal-lab-gateway@demo.service` -> `personal-lab-gateway@.service`
                if language == "Systemd" {
                    if let Some((unit_prefix, rest)) = leaf.split_once('@') {
                        if let Some((_, unit_ext)) = rest.rsplit_once('.') {
                            let tmpl = format!("{unit_prefix}@.{unit_ext}");
                            if let Some(found) = self
                                .by_basename
                                .get(&tmpl)
                                .and_then(|list| unique(list.iter().copied()))
                            {
                                return Some(found.to_owned());
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn go_package_files(&self, import_path: &str) -> Vec<String> {
        let raw = import_path.trim().trim_matches('"');
        let mut best_match: Option<(usize, String)> = None;
        for (mod_dir, mod_name) in &self.go_modules {
            if raw == mod_name {
                let cand = mod_dir.clone();
                if best_match.as_ref().is_none_or(|(len, _)| mod_name.len() > *len) {
                    best_match = Some((mod_name.len(), cand));
                }
            } else if let Some(sub) = raw.strip_prefix(&format!("{mod_name}/")) {
                let cand = if mod_dir.is_empty() {
                    normalize_logical_path(sub)
                } else {
                    normalize_logical_path(&format!("{mod_dir}/{sub}"))
                };
                if best_match.as_ref().is_none_or(|(len, _)| mod_name.len() > *len) {
                    best_match = Some((mod_name.len(), cand));
                }
            }
        }
        let Some((_, pkg_dir)) = best_match else {
            return Vec::new();
        };
        self.go_pkg_dirs
            .get(&pkg_dir)
            .map(|list| {
                list.iter()
                    .filter(|p| !is_test_path(p))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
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
        // Same-directory package/namespace sibling resolution for Go, Java, Kotlin, and C#
        if self.files.get(path).is_some_and(|a| {
            matches!(a.language.as_str(), "Go" | "Java" | "Kotlin" | "C#")
        }) {
            let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
            let caller_is_test = is_test_path(path);
            let mut pkg_matches = Vec::new();
            for (sib_path, sib_analysis) in self.files {
                let sib_dir = sib_path.rsplit_once('/').map_or("", |(d, _)| d);
                if sib_dir != dir
                    || sib_path == path
                    || (!caller_is_test && is_test_path(sib_path))
                {
                    continue;
                }
                for node in &sib_analysis.nodes {
                    if !symbol_matches_kind(&node.kind, kind) || node.name != tail {
                        continue;
                    }
                    let qualified = node
                        .metadata
                        .get("qualified_name")
                        .map_or(node.name.as_str(), String::as_str);
                    let ok = if prefix.is_empty() {
                        !qualified.contains('.')
                            || enclosing
                                .is_some_and(|owner| qualified == format!("{owner}.{tail}"))
                    } else {
                        qualified == format!("{prefix}.{tail}")
                            || qualified.ends_with(&format!(".{prefix}.{tail}"))
                    };
                    if ok {
                        pkg_matches.push(node);
                    }
                }
            }
            if let Some(hit) = unique(pkg_matches) {
                return Some(hit);
            }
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
        if !prefix.is_empty() {
            let root_seg = prefix.split('.').next().unwrap_or(prefix);
            if let Some(crate_entry) = self.rust_crates.get(root_seg) {
                let target_file = if prefix.contains('.') {
                    let sub = prefix
                        .strip_prefix(root_seg)
                        .unwrap_or("")
                        .trim_start_matches('.');
                    self.module(crate_entry, &sub.replace('.', "::"), "Rust")
                        .unwrap_or_else(|| crate_entry.clone())
                } else {
                    crate_entry.clone()
                };
                let found =
                    self.find_in_module_or_reexports(&target_file, tail, tail, false, kind, 0);
                if let Some(hit) = unique(found) {
                    return Some(hit);
                }
            }
        }
        if prefix.is_empty() && !imported.is_empty() {
            let mut matches = Vec::new();
            for imp_file in imported {
                matches
                    .extend(self.find_in_module_or_reexports(imp_file, tail, tail, false, kind, 0));
            }
            if let Some(hit) = unique(matches) {
                return Some(hit);
            }
        }
        if !prefix.is_empty()
            && kind == KIND_CALL
            && prefix.starts_with(char::is_uppercase)
            && !prefix.contains('.')
        {
            if let Some(hit) = self.typed_method(path, &reference.query, imported) {
                return Some(hit);
            }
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

    fn rust_crate_src_dir(&self, path: &str) -> String {
        let mut dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        loop {
            for marker in ["lib.rs", "main.rs"] {
                let check = if dir.is_empty() {
                    marker.to_string()
                } else {
                    format!("{dir}/{marker}")
                };
                if self.files.contains_key(&check) {
                    return dir.to_string();
                }
            }
            if dir.is_empty() {
                break;
            }
            dir = dir.rsplit_once('/').map_or("", |(d, _)| d);
        }
        "src".to_string()
    }

    fn typed_method(
        &self,
        path: &str,
        query: &str,
        imported: &BTreeSet<String>,
    ) -> Option<&'a Node> {
        let (type_name, method_name) = query.split_once('.')?;
        let suffix = format!(".{method_name}");
        let expected_qual = format!("{type_name}.{method_name}");
        let matches: Vec<&'a Node> = self
            .by_name
            .get(&method_name.to_lowercase())
            .into_iter()
            .flatten()
            .copied()
            .filter(|node| {
                node.name == method_name
                    && matches!(node.kind.as_str(), "method" | "function")
                    && node.metadata.get("qualified_name").is_some_and(|q| {
                        q == &expected_qual
                            || q.ends_with(&format!(".{expected_qual}"))
                            || (q.contains(type_name) && q.ends_with(&suffix))
                    })
            })
            .collect();
        if matches.is_empty() {
            return None;
        }
        // Prefer same file -> imported files -> unique repo-wide match
        if let Some(local) = unique(matches.iter().copied().filter(|n| n.span.path == path)) {
            return Some(local);
        }
        if let Some(imp) = unique(
            matches
                .iter()
                .copied()
                .filter(|n| imported.contains(&n.span.path)),
        ) {
            return Some(imp);
        }
        unique(matches)
    }

    fn api_targets(&self, query: &str) -> Vec<&'a Node> {
        if let Some(command) = query.strip_prefix("tauri:") {
            return unique(
                self.by_name
                    .get(&command.to_lowercase())
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|node| node.metadata.contains_key("tauri_command")),
            )
            .into_iter()
            .collect();
        }
        let (method, path) = query.split_once(' ').unwrap_or(("ANY", query));
        let path = path.split(['?', '#']).next().unwrap_or(path);
        if !path.starts_with('/') {
            return Vec::new();
        }
        let has_client_param = path.contains("{param}");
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
            return vec![exact];
        }
        if has_client_param && routes.len() <= 4 {
            return routes;
        }
        unique(routes).into_iter().collect()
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
        let pattern_is_param =
            part.starts_with('[') || part.starts_with(':') || part.starts_with('{');
        let client_is_param = segment == "{param}";
        if part != segment
            && !((pattern_is_param || client_is_param) && !segment.is_empty() && !part.is_empty())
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
