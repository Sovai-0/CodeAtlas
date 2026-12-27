mod extract;
mod frameworks;
mod model;
mod resolve;
mod scanner;

use atlas_contract::{Analysis, Edge, Reference};
use std::collections::BTreeMap;
use std::path::Path;
use tree_sitter::{Language, Parser};

pub const ANALYZER_VERSION: u32 = 4;

pub fn uses_v4_analysis(path: &str) -> bool {
    matches!(
        language(path, "").0,
        "Go" | "Rust" | "C#" | "TypeScript" | "TSX" | "JavaScript"
    )
}

pub fn uses_prisma_analysis(path: &str) -> bool {
    matches!(language(path, "").0, "JavaScript" | "TypeScript" | "TSX")
}

pub fn uses_v2_analysis(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(
        base,
        "Cargo.toml" | "tsconfig.json" | "tsconfig.base.json" | "jsconfig.json"
    ) || matches!(
        language(path, "").0,
        "Rust" | "JavaScript" | "TypeScript" | "TSX" | "Python" | "C#" | "Java" | "Kotlin"
    )
}

pub fn uses_v3_analysis(path: &str, prev_language: Option<&str>) -> bool {
    if matches!(prev_language, Some("Text" | "XML" | "Gradle")) {
        return true;
    }
    matches!(
        language(path, "").0,
        "Go" | "Go Module"
            | "Shell"
            | "PowerShell"
            | "HLSL"
            | "GLSL"
            | "Systemd"
            | "INI"
            | "Dockerfile"
            | "Caddyfile"
            | "Batch"
            | "XML"
            | "Gradle"
    ) || path.ends_with(".mcmeta")
}

pub fn analyze(path: &str, source: &str) -> Analysis {
    let (name, grammar) = language(path, source);
    let mut builder = model::AnalysisBuilder::new(path, name, source);
    if let Some(grammar) = grammar {
        let mut parser = Parser::new();
        match parser.set_language(&grammar) {
            Ok(()) => {
                if let Some(tree) = parser.parse(source, None) {
                    if tree.root_node().has_error() {
                        builder
                            .add_diagnostic("Partial syntax tree: the grammar reported an error");
                    }
                    extract::walk(&mut builder, tree.root_node(), source);
                }
            }
            Err(error) => builder.add_diagnostic(format!("Parser unavailable: {error}")),
        }
    }
    frameworks::extract(&mut builder, source);
    builder.build()
}

pub fn resolve(files: &BTreeMap<String, Analysis>) -> (Vec<Edge>, Vec<Reference>) {
    resolve::resolve(files)
}

fn language(path: &str, source: &str) -> (&'static str, Option<Language>) {
    let normalized = path.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or(&normalized);
    let base_lower = base.to_ascii_lowercase();
    match base_lower.as_str() {
        "go.mod" => return ("Go Module", None),
        "dockerfile" | "containerfile" => return ("Dockerfile", None),
        "caddyfile" => return ("Caddyfile", None),
        "gradlew" => return ("Shell", Some(tree_sitter_bash::LANGUAGE.into())),
        ".prettierrc" | ".babelrc" => {
            return ("JSON", Some(tree_sitter_json::LANGUAGE.into()));
        }
        _ if base_lower.starts_with("dockerfile.") || base_lower.starts_with("containerfile.") => {
            return ("Dockerfile", None);
        }
        _ if base_lower.starts_with("caddyfile.") => return ("Caddyfile", None),
        _ => {}
    }

    let ext = Path::new(&normalized)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (name, grammar) = match ext.as_str() {
        "py" | "pyi" => ("Python", tree_sitter_python::LANGUAGE),
        "js" | "jsx" | "cjs" | "mjs" => ("JavaScript", tree_sitter_javascript::LANGUAGE),
        "ts" | "mts" | "cts" => ("TypeScript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
        "tsx" => ("TSX", tree_sitter_typescript::LANGUAGE_TSX),
        "go" => ("Go", tree_sitter_go::LANGUAGE),
        "sh" | "bash" | "zsh" => ("Shell", tree_sitter_bash::LANGUAGE),
        "ps1" | "psm1" | "psd1" => ("PowerShell", tree_sitter_powershell::LANGUAGE),
        "cs" => ("C#", tree_sitter_c_sharp::LANGUAGE),
        "c" => ("C", tree_sitter_c::LANGUAGE),
        "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => ("C++", tree_sitter_cpp::LANGUAGE),
        "hlsl" | "hlsli" | "fx" | "ush" | "usf" => ("HLSL", tree_sitter_hlsl::LANGUAGE_HLSL),
        "glsl" | "vert" | "frag" | "vsh" | "fsh" | "geom" | "comp" | "shader" => {
            ("GLSL", tree_sitter_glsl::LANGUAGE_GLSL)
        }
        "html" | "htm" => ("HTML", tree_sitter_html::LANGUAGE),
        "css" | "scss" => ("CSS", tree_sitter_css::LANGUAGE),
        "json" | "jsonc" | "asmdef" | "asmref" | "mcmeta" => ("JSON", tree_sitter_json::LANGUAGE),
        "yaml" | "yml" | "unity" | "prefab" | "asset" | "meta" => {
            ("YAML", tree_sitter_yaml::LANGUAGE)
        }
        "toml" => ("TOML", tree_sitter_toml_ng::LANGUAGE),
        "rs" => ("Rust", tree_sitter_rust::LANGUAGE),
        "java" => ("Java", tree_sitter_java::LANGUAGE),
        "kt" | "kts" => ("Kotlin", tree_sitter_kotlin_ng::LANGUAGE),
        "gd" => ("GDScript", tree_sitter_gdscript::LANGUAGE),
        "lua" | "luau" => ("Lua", tree_sitter_lua::LANGUAGE),
        "sql" => ("SQL", tree_sitter_sequel::LANGUAGE),
        "prisma" => ("Prisma", tree_sitter_prisma::LANGUAGE),
        "service" | "socket" | "timer" | "mount" | "target" | "path" => {
            return ("Systemd", None);
        }
        "ini" | "cfg" | "conf" | "properties" => return ("INI", None),
        "cmd" | "bat" => return ("Batch", None),
        "md" | "mdx" => return ("Markdown", None),
        "xml" | "csproj" | "props" | "targets" | "config" => return ("XML", None),
        "godot" | "tscn" | "tres" => return ("Godot resource", None),
        "gradle" => return ("Gradle", None),
        _ => return detect_shebang_language(source).unwrap_or(("Text", None)),
    };
    (name, Some(grammar.into()))
}

fn detect_shebang_language(source: &str) -> Option<(&'static str, Option<Language>)> {
    let first = source.lines().next()?.trim_start_matches('\u{feff}').trim();
    let interp = first.strip_prefix("#!")?.to_ascii_lowercase();
    if interp.contains("python") {
        Some(("Python", Some(tree_sitter_python::LANGUAGE.into())))
    } else if interp.contains("pwsh") || interp.contains("powershell") {
        Some(("PowerShell", Some(tree_sitter_powershell::LANGUAGE.into())))
    } else if interp.contains("tsx") || interp.contains("ts-node") {
        Some((
            "TypeScript",
            Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        ))
    } else if interp.contains("node") || interp.contains("deno") || interp.contains("bun") {
        Some(("JavaScript", Some(tree_sitter_javascript::LANGUAGE.into())))
    } else if interp.contains("bash")
        || interp.contains("zsh")
        || interp
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| matches!(tok, "sh" | "dash" | "ash" | "ksh"))
    {
        Some(("Shell", Some(tree_sitter_bash::LANGUAGE.into())))
    } else {
        None
    }
}
