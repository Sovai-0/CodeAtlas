mod extract;
mod frameworks;
mod model;
mod resolve;
mod scanner;

use atlas_contract::{Analysis, Edge, Reference};
use std::collections::BTreeMap;
use std::path::Path;
use tree_sitter::{Language, Parser};

pub const ANALYZER_VERSION: u32 = 2;

pub fn uses_prisma_analysis(path: &str) -> bool {
    matches!(language(path).0, "JavaScript" | "TypeScript" | "TSX")
}

pub fn uses_v2_analysis(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(
        base,
        "Cargo.toml" | "tsconfig.json" | "tsconfig.base.json" | "jsconfig.json"
    ) || matches!(
        language(path).0,
        "Rust" | "JavaScript" | "TypeScript" | "TSX" | "Python" | "C#" | "Java" | "Kotlin"
    )
}

pub fn analyze(path: &str, source: &str) -> Analysis {
    let (name, grammar) = language(path);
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

fn language(path: &str) -> (&'static str, Option<Language>) {
    let ext = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (name, grammar) = match ext.as_str() {
        "py" | "pyi" => ("Python", tree_sitter_python::LANGUAGE),
        "js" | "jsx" | "cjs" | "mjs" => ("JavaScript", tree_sitter_javascript::LANGUAGE),
        "ts" | "mts" | "cts" => ("TypeScript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
        "tsx" => ("TSX", tree_sitter_typescript::LANGUAGE_TSX),
        "cs" => ("C#", tree_sitter_c_sharp::LANGUAGE),
        "c" => ("C", tree_sitter_c::LANGUAGE),
        "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => ("C++", tree_sitter_cpp::LANGUAGE),
        "html" | "htm" => ("HTML", tree_sitter_html::LANGUAGE),
        "css" | "scss" => ("CSS", tree_sitter_css::LANGUAGE),
        "json" | "jsonc" | "asmdef" | "asmref" => ("JSON", tree_sitter_json::LANGUAGE),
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
        "md" | "mdx" => return ("Markdown", None),
        "xml" | "csproj" => return ("XML", None),
        "godot" | "tscn" | "tres" => return ("Godot resource", None),
        "gradle" => return ("Gradle", None),
        _ => return ("Text", None),
    };
    (name, Some(grammar.into()))
}
