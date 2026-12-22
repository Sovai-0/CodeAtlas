use crate::{
    model::{AnalysisBuilder, KIND_ASSET, KIND_DATABASE, KIND_DATAFLOW, KIND_IMPORT},
    scanner::{extract_sql_table_targets, scan_source, CommentSyntax},
};
use atlas_contract::Confidence;
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

macro_rules! pattern {
    ($name:ident, $regex:literal) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($regex).expect("valid framework pattern"));
    };
}

pattern!(
    HTTP,
    r#"(?i)(?:@(?:\w+\.)?|(?:app|router|server)\.)(get|post|put|patch|delete|head|options)\s*\(\s*['"](/[^'"]*)['"]"#
);
pattern!(
    ASSETS,
    r#"(?i)(?:src|href|path|script|main_scene|config)\s*=\s*['"]([^'"]+)['"]"#
);
pattern!(CSS_ASSET, r#"(?i)(?:url\(\s*|@import\s+)['"]?([^'")\s;]+)"#);
pattern!(GUID, r"\bguid:\s*([a-fA-F0-9]{32})\b");
pattern!(
    XML_REF,
    r#"(?i)(?:ProjectReference\s+Include|android:name|android:resource)\s*=\s*"([^"]+)""#
);
pattern!(
    XML_PKG_REF,
    r#"(?i)PackageReference\s+Include\s*=\s*"([^"]+)"(?:\s+Version\s*=\s*"([^"]+)")?"#
);
pattern!(
    XML_DEF_NAME,
    r#"(?i)<(?:defName|Target\s+Name)\s*(?:=\s*"([^"]+)"|>([^<]+)</defName>)"#
);
pattern!(
    GRADLE_DEP,
    r#"(?i)\b(?:implementation|api|testImplementation|classpath|runtimeOnly)\s*\(?\s*['"]([^'"]+)['"]"#
);
pattern!(
    GRADLE_TASK,
    r#"(?:^\s*task\s+([A-Za-z_][A-Za-z_0-9]*)|tasks\.register\s*\(\s*['"]([A-Za-z_][A-Za-z_0-9-]*)['"])"#
);
pattern!(
    GO_HTTP,
    r#"\b(?:HandleFunc|Handle)\s*\(\s*["'](?:(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+)?(/[^"']*)["']"#
);
pattern!(
    CMAKE_TARGET,
    r"(?i)\b(?:add_executable|add_library)\s*\(\s*([^\s)]+)"
);
pattern!(
    PRISMA_MODEL,
    r"^\s*(?:model|view)\s+([A-Za-z_][A-Za-z_0-9]*)\s*\{"
);
pattern!(
    SQL_TABLE,
    r#"(?i)\bCREATE\s+(?:TABLE|VIEW)\s+(?:IF\s+NOT\s+EXISTS\s+)?["]?([A-Za-z_][A-Za-z_0-9]*)["]?"#
);
pattern!(MARKDOWN_LINK, r"\[[^\]]*\]\(([^)\s]+)\)");
pattern!(
    TEST_CASE,
    r#"(?:^|\s)(?:it|test|describe)\s*\(\s*['"]([^'"]+)['"]"#
);
pattern!(PY_TEST, r"^\s*def\s+(test_[A-Za-z_0-9]+)\s*\(");
pattern!(GDSCRIPT_CLASS, r"^\s*class_name\s+([A-Za-z_][A-Za-z_0-9]*)");
pattern!(
    FASTAPI_DEPENDS,
    r"\bDepends\s*\(\s*([A-Za-z_][A-Za-z_0-9.]*)\s*\)"
);
pattern!(
    MIDDLEWARE_USE,
    r"\b(?:app|router|server)\.use\s*\(\s*([A-Za-z_][A-Za-z_0-9.]*)\s*[,)]"
);
pattern!(
    EVENT_EMIT,
    r#"\.(?:emit|publish|dispatch_event)\s*\(\s*['"]([A-Za-z0-9_:.-]+)['"]"#
);
pattern!(
    EVENT_LISTEN,
    r#"\.(?:on|once|subscribe|add_listener)\s*\(\s*['"]([A-Za-z0-9_:.-]+)['"]"#
);
pattern!(
    ENV_VAR,
    r#"(?:process\.env\.([A-Z][A-Z0-9_]{1,})|import\.meta\.env\.([A-Z][A-Z0-9_]{1,})|(?:os\.getenv|os\.environ\.get|std::env::var|os\.Getenv|os\.LookupEnv)\s*\(\s*['"]([A-Z][A-Z0-9_]{1,})['"]|\$env:([A-Z][A-Z0-9_]{1,}))"#
);

pub fn extract(builder: &mut AnalysisBuilder, source: &str) {
    let path = builder.path().to_owned();
    let file = builder.file_node_id().to_owned();
    let language = builder.language().to_owned();
    let basename = path.rsplit('/').next().unwrap_or(&path);
    let test_file = is_test_path(&path);
    if test_file {
        builder.set_file_metadata("test", "true");
    }
    if basename == "route.ts"
        || basename == "route.js"
        || basename == "route.tsx"
        || basename == "route.jsx"
    {
        next_routes(builder, &path);
    }
    if is_entry_file(&path) {
        builder.add_entry_point(basename, None, 1, 1);
    }
    if matches!(
        basename,
        "package.json"
            | "fabric.mod.json"
            | "tauri.conf.json"
            | "tsconfig.json"
            | "tsconfig.base.json"
            | "jsconfig.json"
    ) || path.ends_with(".asmdef")
    {
        json_facts(builder, source, &path);
    }
    if basename == "Cargo.toml" {
        cargo_package_facts(builder, source);
    }
    if basename == "go.mod" {
        go_mod_facts(builder, source, &file);
    }
    if matches!(language.as_str(), "Systemd" | "INI") {
        systemd_and_ini_facts(builder, source, &language, &file);
    }
    if language == "Dockerfile" {
        dockerfile_facts(builder, source, &file);
    }
    if language == "Caddyfile" {
        caddyfile_facts(builder, source);
    }
    if language == "Batch" {
        batch_facts(builder, source, &file);
    }
    if basename == "Cargo.toml"
        || basename == "pyproject.toml"
        || basename.starts_with("requirements")
    {
        manifest_dependencies(builder, source, basename, &file);
    }
    if language == "SQL" {
        for (index, raw) in source.lines().enumerate() {
            let line = index as u32 + 1;
            if let Some(table) = SQL_TABLE.captures(raw) {
                add_once(builder, "table", &table[1], line);
            }
        }
    }

    let lines = scan_source(source, comment_syntax(&language));
    for row in lines {
        let line = row.line_no;
        let raw = row.raw;
        let code = row.code.trim();
        if code.is_empty() && !matches!(language.as_str(), "Markdown" | "Godot resource" | "HTML") {
            continue;
        }
        let is_script = matches!(
            language.as_str(),
            "Python" | "JavaScript" | "TypeScript" | "TSX"
        );
        if is_script {
            for found in HTTP.captures_iter(raw).filter(|m| code.contains(&m[1])) {
                let owner = owner_at(builder, line);
                let handler = (owner != file).then_some(owner.as_str());
                builder.add_route(&found[1], &found[2], handler, line, line);
            }
            for found in FASTAPI_DEPENDS.captures_iter(code) {
                let owner = owner_at(builder, line);
                builder.add_reference(&owner, &found[1], "call", builder.span(line, line));
            }
            for found in MIDDLEWARE_USE.captures_iter(code) {
                builder.add_reference(&file, &found[1], "call", builder.span(line, line));
            }
            for found in EVENT_EMIT.captures_iter(raw) {
                let owner = owner_at(builder, line);
                let ev_name = format!("event:{}", &found[1]);
                add_once(builder, "event", &ev_name, line);
                builder.add_reference(&owner, &ev_name, KIND_DATAFLOW, builder.span(line, line));
            }
            for found in EVENT_LISTEN.captures_iter(raw) {
                let owner = owner_at(builder, line);
                let ev_name = format!("event:{}", &found[1]);
                add_once(builder, "event", &ev_name, line);
                builder.add_reference(&owner, &ev_name, "references", builder.span(line, line));
            }
        }
        if language == "Go" {
            for found in GO_HTTP.captures_iter(raw).filter(|m| code.contains(&m[2])) {
                let verb = found.get(1).map_or("ANY", |m| m.as_str());
                let owner = owner_at(builder, line);
                let handler = (owner != file).then_some(owner.as_str());
                builder.add_route(verb, &found[2], handler, line, line);
            }
        }
        if matches!(language.as_str(), "Prisma" | "GDScript") {
            let pattern = if language == "Prisma" {
                &*PRISMA_MODEL
            } else {
                &*GDSCRIPT_CLASS
            };
            let kind = if language == "Prisma" {
                "model"
            } else {
                "class"
            };
            if let Some(found) = pattern.captures(code) {
                add_once(builder, kind, &found[1], line);
            }
        }
        if language == "SQL" {
            for (_, table) in extract_sql_table_targets(raw) {
                let evidence = builder.span(line, line);
                builder.add_reference(&file, &table, KIND_DATABASE, evidence.clone());
                builder.add_reference(&file, &table, KIND_DATAFLOW, evidence);
            }
        } else if is_script || matches!(language.as_str(), "Rust" | "C#" | "Go") {
            for literal in &row.strings {
                if literal.value.len() < 10 || !looks_like_sql(&literal.value) {
                    continue;
                }
                for (_, table) in extract_sql_table_targets(&literal.value) {
                    let evidence = builder.span(line, line);
                    let owner = owner_at(builder, line);
                    builder.add_reference(&owner, &table, KIND_DATABASE, evidence.clone());
                    builder.add_reference(&owner, &table, KIND_DATAFLOW, evidence);
                }
            }
        }
        if matches!(language.as_str(), "HTML" | "Godot resource") {
            for found in ASSETS.captures_iter(raw) {
                builder.add_asset_reference(&found[1], None, line);
            }
        }
        if language == "CSS" {
            for found in CSS_ASSET.captures_iter(raw) {
                if !found[1].starts_with("data:") {
                    builder.add_asset_reference(&found[1], None, line);
                }
            }
        }
        if language == "Markdown" {
            for found in MARKDOWN_LINK.captures_iter(raw) {
                if !found[1].starts_with('#') && !found[1].contains("://") {
                    let path = found[1].split('#').next().unwrap_or_default();
                    builder.add_reference(&file, path, "references", builder.span(line, line));
                }
            }
        }
        if [".meta", ".unity", ".prefab", ".asset"]
            .iter()
            .any(|ext| path.ends_with(ext))
        {
            for found in GUID.captures_iter(raw) {
                if path.ends_with(".meta") && code.starts_with("guid:") {
                    builder.set_file_metadata("guid", found[1].to_ascii_lowercase());
                } else {
                    builder.add_reference(
                        &file,
                        &format!("guid:{}", &found[1]),
                        KIND_ASSET,
                        builder.span(line, line),
                    );
                }
            }
        }
        if basename == "AndroidManifest.xml" || path.ends_with(".csproj") || language == "XML" {
            for found in XML_REF.captures_iter(raw) {
                let target = found[1].replace('\\', "/");
                let kind = if path.ends_with(".csproj") {
                    KIND_IMPORT
                } else {
                    KIND_ASSET
                };
                builder.add_reference(&file, &target, kind, builder.span(line, line));
            }
            if path.ends_with(".csproj") || path.ends_with(".props") {
                for found in XML_PKG_REF.captures_iter(raw) {
                    let mut meta = BTreeMap::new();
                    if let Some(ver) = found.get(2) {
                        meta.insert("version".into(), ver.as_str().into());
                    }
                    builder.add_external_dependency(
                        &found[1],
                        Some(&file),
                        line,
                        meta,
                        "MSBuild PackageReference",
                    );
                }
            } else if builder.nodes.len() < 65 {
                if let Some(found) = XML_DEF_NAME.captures(raw) {
                    if let Some(def_name) = found.get(1).or_else(|| found.get(2)) {
                        let clean = def_name.as_str().trim();
                        if !clean.is_empty() && clean.len() < 120 {
                            add_once(builder, "config_key", clean, line);
                        }
                    }
                }
            }
        }
        if path.ends_with(".gradle") || path.ends_with(".gradle.kts") {
            for found in GRADLE_DEP.captures_iter(raw) {
                builder.add_external_dependency(
                    &found[1],
                    None,
                    line,
                    BTreeMap::new(),
                    "Gradle dependency declaration",
                );
            }
            if let Some(task_cap) = GRADLE_TASK.captures(code) {
                if let Some(tname) = task_cap.get(1).or_else(|| task_cap.get(2)) {
                    add_once(builder, "function", tname.as_str(), line);
                }
            }
        }
        if basename == "CMakeLists.txt" {
            for found in CMAKE_TARGET.captures_iter(code) {
                builder.add_entry_point(&found[1], None, line, line);
            }
        }
        if is_script
            || matches!(
                language.as_str(),
                "Rust" | "Java" | "Kotlin" | "C#" | "Go" | "Shell" | "PowerShell"
            )
        {
            for found in ENV_VAR.captures_iter(raw) {
                if let Some(var_name) = found
                    .get(1)
                    .or_else(|| found.get(2))
                    .or_else(|| found.get(3))
                    .or_else(|| found.get(4))
                {
                    let key = var_name.as_str();
                    let existing = builder
                        .nodes
                        .first()
                        .and_then(|n| n.metadata.get("env_vars"))
                        .cloned()
                        .unwrap_or_default();
                    let mut items: Vec<&str> =
                        existing.split(',').filter(|s| !s.is_empty()).collect();
                    if !items.contains(&key) && items.len() < 24 {
                        items.push(key);
                        builder.set_file_metadata("env_vars", items.join(","));
                    }
                }
            }
        }
        if (test_file || is_script) && !code.starts_with("//") {
            for found in TEST_CASE.captures_iter(raw).filter(|_| {
                code.contains("test(") || code.contains("it(") || code.contains("describe(")
            }) {
                add_test(builder, &found[1], line, &file);
            }
            if test_file && language == "Python" {
                if let Some(found) = PY_TEST.captures(code) {
                    add_test(builder, &found[1], line, &file);
                }
            }
        }
    }
}

fn next_routes(builder: &mut AnalysisBuilder, path: &str) {
    let Some((_, tail)) = format!("/{path}")
        .split_once("/app/")
        .map(|(left, right)| (left.to_owned(), right.to_owned()))
    else {
        return;
    };
    let segment = tail.rsplit_once('/').map_or("", |(dir, _)| dir);
    let endpoint = format!(
        "/{}",
        segment
            .split('/')
            .filter(|part| !part.starts_with(['(', '@']))
            .collect::<Vec<_>>()
            .join("/")
    );
    let handlers = builder
        .nodes
        .iter()
        .filter(|node| {
            matches!(
                node.name.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
            ) && node.metadata.contains_key("exported")
        })
        .map(|node| {
            (
                node.name.clone(),
                node.id.clone(),
                node.span.start_line,
                node.span.end_line,
            )
        })
        .collect::<Vec<_>>();
    for (method, id, start, end) in handlers {
        builder.add_route(&method, &endpoint, Some(&id), start, end);
    }
}

fn strip_jsonc(source: &str) -> String {
    let stripped = scan_source(source, CommentSyntax::SlashAndBlock)
        .into_iter()
        .map(|row| row.code)
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    let mut in_str = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_str {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            continue;
        }
        if ch == ',' {
            let mut look = chars.clone();
            while look.peek().is_some_and(|c| c.is_whitespace()) {
                look.next();
            }
            if matches!(look.peek(), Some('}' | ']')) {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn go_mod_facts(builder: &mut AnalysisBuilder, source: &str, file: &str) {
    let mut in_require = false;
    for (idx, raw) in source.lines().enumerate() {
        let line = idx as u32 + 1;
        let code = raw.split("//").next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        if let Some(rest) = code.strip_prefix("module ") {
            let mod_name = rest.trim().trim_matches('"');
            if !mod_name.is_empty() {
                builder.set_file_metadata("go_module", mod_name);
                add_once(builder, "config_key", mod_name, line);
            }
            continue;
        }
        if code.starts_with("require (") || code == "require(" {
            in_require = true;
            continue;
        }
        if in_require && code == ")" {
            in_require = false;
            continue;
        }
        let req_body = if in_require {
            Some(code)
        } else {
            code.strip_prefix("require ").map(str::trim)
        };
        if let Some(req) = req_body {
            let mut parts = req.split_whitespace();
            if let Some(pkg) = parts.next() {
                let pkg = pkg.trim_matches('"');
                if !pkg.is_empty() && pkg.contains('/') {
                    let mut meta = BTreeMap::new();
                    if let Some(ver) = parts.next() {
                        meta.insert("version".into(), ver.into());
                    }
                    builder.add_external_dependency(pkg, Some(file), line, meta, "go.mod require");
                }
            }
        }
    }
}

fn systemd_and_ini_facts(builder: &mut AnalysisBuilder, source: &str, language: &str, file: &str) {
    let mut current_section = String::new();
    let mut added_keys = 0usize;
    for (idx, raw) in source.lines().enumerate() {
        let line = idx as u32 + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() > 2 {
            current_section = trimmed[1..trimmed.len() - 1].trim().to_string();
            if language == "Systemd" || added_keys < 48 {
                add_once(builder, "config_key", &current_section, line);
                added_keys += 1;
            }
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() {
            continue;
        }
        if language == "INI" && added_keys < 48 {
            let qualified = if current_section.is_empty() {
                key.to_string()
            } else {
                format!("{current_section}.{key}")
            };
            add_once(builder, "config_key", &qualified, line);
            added_keys += 1;
        }
        if language != "Systemd" || val.is_empty() {
            continue;
        }
        let evidence = builder.span(line, line);
        if matches!(
            key,
            "ExecStart"
                | "ExecStartPre"
                | "ExecStartPost"
                | "ExecReload"
                | "ExecStop"
                | "WorkingDirectory"
                | "EnvironmentFile"
        ) {
            let cleaned_cmd = val.trim_start_matches(['-', '@', '+', '!', ':']);
            for tok in cleaned_cmd.split_whitespace() {
                let t = tok.trim_matches(['"', '\'']).trim_start_matches('-');
                if t.is_empty() || (!t.contains('/') && !t.ends_with(".sh") && !t.ends_with(".py"))
                {
                    continue;
                }
                let leaf = t.rsplit('/').next().unwrap_or(t);
                if matches!(
                    leaf,
                    "bash" | "sh" | "env" | "python" | "python3" | "systemctl" | "flock" | "nice"
                ) {
                    continue;
                }
                if key == "ExecStart" {
                    builder.add_entry_point(leaf, None, line, line);
                }
                builder.add_reference(file, t, "references", evidence.clone());
            }
        } else if matches!(
            key,
            "Unit"
                | "Requires"
                | "Wants"
                | "BindsTo"
                | "PartOf"
                | "After"
                | "Before"
                | "Triggers"
                | "Sockets"
        ) {
            for unit in val.split_whitespace() {
                if unit.contains('.') {
                    builder.add_reference(file, unit, KIND_IMPORT, evidence.clone());
                }
            }
        }
    }
}

fn dockerfile_facts(builder: &mut AnalysisBuilder, source: &str, file: &str) {
    for (idx, raw) in source.lines().enumerate() {
        let line = idx as u32 + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(instr) = parts.next() else {
            continue;
        };
        match instr.to_ascii_uppercase().as_str() {
            "FROM" => {
                let mut image = None;
                let mut stage = None;
                while let Some(tok) = parts.next() {
                    if tok.starts_with("--") {
                        continue;
                    }
                    if image.is_none() {
                        image = Some(tok);
                    } else if tok.eq_ignore_ascii_case("AS") {
                        stage = parts.next();
                        break;
                    }
                }
                if let Some(img) = image.filter(|i| *i != "scratch") {
                    builder.add_external_dependency(
                        img,
                        Some(file),
                        line,
                        BTreeMap::new(),
                        "Docker base image",
                    );
                }
                if let Some(st) = stage {
                    add_once(builder, "module", st, line);
                }
            }
            "COPY" | "ADD" => {
                let args: Vec<&str> = parts
                    .filter(|p| !p.starts_with("--"))
                    .map(|p| p.trim_matches(['"', '\'', '[', ']', ',']))
                    .collect();
                if args.len() >= 2 {
                    for src_arg in &args[..args.len() - 1] {
                        if !src_arg.is_empty()
                            && *src_arg != "."
                            && !src_arg.contains('*')
                            && !src_arg.starts_with('/')
                        {
                            builder.add_reference(
                                file,
                                src_arg,
                                "references",
                                builder.span(line, line),
                            );
                        }
                    }
                }
            }
            "ENTRYPOINT" | "CMD" => {
                let rest = trimmed[instr.len()..].trim();
                builder.add_entry_point(instr, None, line, line);
                for tok in rest.split(|c: char| {
                    c.is_whitespace() || matches!(c, '[' | ']' | '"' | '\'' | ',')
                }) {
                    if (tok.ends_with(".sh") || tok.ends_with(".py") || tok.contains('/'))
                        && !matches!(tok, "/bin/sh" | "/bin/bash")
                    {
                        builder.add_reference(file, tok, "references", builder.span(line, line));
                    }
                }
            }
            _ => {}
        }
    }
}

fn caddyfile_facts(builder: &mut AnalysisBuilder, source: &str) {
    for (idx, raw) in source.lines().enumerate() {
        let line = idx as u32 + 1;
        let code = raw.split('#').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        if code.ends_with('{') && !raw.starts_with([' ', '\t']) {
            let site = code.trim_end_matches('{').trim();
            if !site.is_empty() && !site.starts_with('(') {
                add_once(builder, "entry_point", site, line);
            }
        } else if let Some(rest) = code
            .strip_prefix("handle_path ")
            .or_else(|| code.strip_prefix("handle "))
            .or_else(|| code.strip_prefix("route "))
        {
            let route_pat = rest.split_whitespace().next().unwrap_or("").trim();
            if route_pat.starts_with('/') {
                builder.add_route("ANY", route_pat, None, line, line);
            }
        }
    }
}

fn batch_facts(builder: &mut AnalysisBuilder, source: &str, file: &str) {
    for (idx, raw) in source.lines().enumerate() {
        let line = idx as u32 + 1;
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty() || lower.starts_with("rem ") || trimmed.starts_with("::") {
            continue;
        }
        if let Some(label) = trimmed.strip_prefix(':') {
            let name = label.split_whitespace().next().unwrap_or("").trim();
            if !name.is_empty()
                && !name.eq_ignore_ascii_case("eof")
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            {
                add_once(builder, "function", name, line);
            }
            continue;
        }
        for tok in trimmed.split_whitespace() {
            let clean = tok
                .trim_matches(['"', '\''])
                .replace("%~dp0", "")
                .replace('\\', "/");
            let cl = clean.to_ascii_lowercase();
            if cl.ends_with(".ps1")
                || cl.ends_with(".sh")
                || cl.ends_with(".py")
                || cl.ends_with(".cmd")
                || cl.ends_with(".bat")
            {
                builder.add_reference(file, &clean, "references", builder.span(line, line));
            }
        }
    }
}

fn cargo_package_facts(builder: &mut AnalysisBuilder, source: &str) {
    let mut in_package = false;
    for line in source.lines() {
        let code = line.split('#').next().unwrap_or("").trim();
        if code.starts_with('[') {
            in_package = code == "[package]";
            continue;
        }
        if in_package {
            if let Some((k, v)) = code.split_once('=') {
                if k.trim() == "name" {
                    let pkg = v.trim().trim_matches(['"', '\'']).replace('-', "_");
                    if !pkg.is_empty() {
                        builder.set_file_metadata("rust_crate", pkg);
                    }
                    break;
                }
            }
        }
    }
}

fn json_facts(builder: &mut AnalysisBuilder, source: &str, path: &str) {
    let basename = path.rsplit('/').next().unwrap_or(path);
    let data = match serde_json::from_str::<serde_json::Value>(source).or_else(|_| {
        if matches!(
            basename,
            "tsconfig.json" | "tsconfig.base.json" | "jsconfig.json"
        ) {
            serde_json::from_str::<serde_json::Value>(&strip_jsonc(source))
        } else {
            Err(serde_json::Error::io(std::io::Error::other("not jsonc")))
        }
    }) {
        Ok(val) => val,
        Err(_) => return,
    };
    if let Some(compiler) = data.get("compilerOptions").and_then(|c| c.as_object()) {
        let base_url = compiler
            .get("baseUrl")
            .and_then(|b| b.as_str())
            .unwrap_or(".")
            .trim()
            .trim_matches('/')
            .trim_start_matches("./");
        if let Some(paths) = compiler.get("paths").and_then(|p| p.as_object()) {
            let mut pairs = Vec::new();
            for (alias, targets) in paths {
                let Some(first_target) = targets
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(|v| v.as_str())
                else {
                    continue;
                };
                let clean_alias = alias.trim().trim_end_matches('*');
                let clean_target = first_target
                    .trim()
                    .trim_start_matches("./")
                    .trim_end_matches('*');
                let full_target = if base_url.is_empty() || base_url == "." {
                    clean_target.to_string()
                } else if clean_target.is_empty() {
                    format!("{base_url}/")
                } else {
                    format!("{base_url}/{clean_target}")
                };
                if !clean_alias.is_empty() && !clean_alias.contains([';', '=']) {
                    pairs.push(format!("{clean_alias}=>{full_target}"));
                }
            }
            if !pairs.is_empty() {
                builder.set_file_metadata("ts_paths", pairs.join(";"));
            }
        } else if !base_url.is_empty() && base_url != "." {
            builder.set_file_metadata("ts_base_url", base_url);
        }
    }
    for section in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        if let Some(entries) = data[section].as_object() {
            for (name, version) in entries {
                let mut metadata = BTreeMap::new();
                if let Some(version) = version.as_str() {
                    metadata.insert("version".into(), version.into());
                }
                builder.add_external_dependency(
                    name,
                    None,
                    find_line(source, name),
                    metadata,
                    section,
                );
            }
        }
    }
    if let Some(entries) = data["entrypoints"].as_object() {
        let file = builder.file_node_id().to_owned();
        for (role, values) in entries {
            for value in values.as_array().into_iter().flatten() {
                if let Some(class) = value.as_str().or_else(|| value["value"].as_str()) {
                    let line = find_line(source, class);
                    let point = builder.add_entry_point(role, None, line, line);
                    builder.add_reference(&point, class, "references", builder.span(line, line));
                    builder.add_reference(&file, class, "entry_point", builder.span(line, line));
                }
            }
        }
    }
    if path.ends_with(".asmdef") {
        if let Some(name) = data["name"].as_str() {
            builder.set_file_metadata("assembly", name);
        }
        let file = builder.file_node_id().to_owned();
        for value in data["references"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.as_str())
        {
            let query = value
                .strip_prefix("GUID:")
                .map_or_else(|| format!("assembly:{value}"), |id| format!("guid:{id}"));
            builder.add_reference(
                &file,
                &query,
                KIND_IMPORT,
                builder.span(find_line(source, value), find_line(source, value)),
            );
        }
    }
    for value in [
        data["main"].as_str(),
        data["module"].as_str(),
        data["build"]["frontendDist"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        builder.add_asset_reference(value, None, find_line(source, value));
    }
}

fn manifest_dependencies(builder: &mut AnalysisBuilder, source: &str, basename: &str, file: &str) {
    let mut dependencies = basename.starts_with("requirements");
    for (index, line) in source.lines().enumerate() {
        let code = line.trim();
        if code.starts_with('[') {
            dependencies = code.contains("dependencies");
            continue;
        }
        if !dependencies || code.starts_with(['-', '#']) {
            continue;
        }
        let name = code
            .split(|character: char| {
                matches!(character, '=' | '>' | '<' | '[' | '!' | ';' | '~' | '@')
                    || character.is_whitespace()
            })
            .next()
            .unwrap_or_default();
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        {
            builder.add_external_dependency(
                name,
                Some(file),
                index as u32 + 1,
                BTreeMap::new(),
                "Dependency manifest",
            );
        }
    }
}

fn add_once(builder: &mut AnalysisBuilder, kind: &str, name: &str, line: u32) {
    if builder
        .nodes
        .iter()
        .any(|node| node.kind == kind && node.name == name && node.span.start_line == line)
    {
        return;
    }
    builder.add_symbol_node(kind, name, name, line, line, None, BTreeMap::new());
}

fn add_test(builder: &mut AnalysisBuilder, name: &str, line: u32, file: &str) {
    let symbol = builder.add_symbol_node("test", name, name, line, line, None, BTreeMap::new());
    builder.add_edge(
        file,
        &symbol,
        "test",
        Confidence::Explicit,
        builder.span(line, line),
        "Test declaration",
    );
}

fn find_line(source: &str, value: &str) -> u32 {
    source
        .lines()
        .position(|line| line.contains(value))
        .map_or(1, |index| index as u32 + 1)
}

fn owner_at(builder: &AnalysisBuilder, line: u32) -> String {
    builder
        .nodes
        .iter()
        .filter(|n| {
            matches!(n.kind.as_str(), "method" | "function")
                && n.span.start_line <= line
                && n.span.end_line >= line
        })
        .min_by_key(|n| n.span.end_line - n.span.start_line)
        .map_or_else(|| builder.file_node_id().to_owned(), |n| n.id.clone())
}

pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or(&lower);
    lower.split('/').any(|dir| {
        matches!(
            dir,
            "__tests__" | "tests" | "e2e" | "androidtest" | "gametest"
        )
    }) || leaf.starts_with("test_")
        || leaf.contains(".test.")
        || leaf.contains(".spec.")
        || leaf.ends_with("_test.py")
        || leaf.ends_with("_test.go")
        || leaf.ends_with("test.java")
        || leaf.ends_with("tests.java")
        || leaf.ends_with("test.kt")
        || leaf.ends_with("test.cs")
        || leaf.ends_with("tests.cs")
}

fn is_entry_file(path: &str) -> bool {
    [
        "main.rs",
        "main.go",
        "main.py",
        "__main__.py",
        "main.tsx",
        "main.jsx",
        "Program.cs",
    ]
    .contains(&path.rsplit('/').next().unwrap_or_default())
}

fn looks_like_sql(text: &str) -> bool {
    let text = text.trim_start().to_ascii_uppercase();
    [
        "SELECT ",
        "UPDATE ",
        "INSERT INTO ",
        "DELETE FROM ",
        "WITH ",
    ]
    .iter()
    .any(|verb| text.starts_with(verb))
}

fn comment_syntax(language: &str) -> CommentSyntax {
    match language {
        "Python" => CommentSyntax::HashAndTripleQuote,
        "GDScript"
        | "YAML"
        | "TOML"
        | "Godot resource"
        | "Shell"
        | "PowerShell"
        | "Systemd"
        | "INI"
        | "Dockerfile"
        | "Caddyfile" => CommentSyntax::HashOnly,
        "SQL" => CommentSyntax::SqlDashAndBlock,
        "Lua" => CommentSyntax::LuaDashAndBracket,
        "HTML" | "XML" => CommentSyntax::HtmlComment,
        "CSS" => CommentSyntax::CssBlockOnly,
        "Prisma" => CommentSyntax::PrismaSlash,
        "Markdown" | "Text" | "Go Module" | "Batch" => CommentSyntax::None,
        _ => CommentSyntax::SlashAndBlock,
    }
}
