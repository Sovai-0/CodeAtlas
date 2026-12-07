use atlas_contract::{Analysis, Confidence};
use atlas_engine::{analyze, resolve};
use std::collections::BTreeMap;

#[test]
fn tree_sitter_parses_representative_syntax_for_each_language() {
    let fixtures = [
        (
            "fixture.py",
            "def work():\n    return True\n",
            "Python",
            Some("work"),
        ),
        (
            "fixture.js",
            "export function work() { return true; }",
            "JavaScript",
            Some("work"),
        ),
        (
            "fixture.jsx",
            "export const Work = () => <p>hello</p>;",
            "JavaScript",
            Some("Work"),
        ),
        (
            "fixture.ts",
            "export function work(): boolean { return true; }",
            "TypeScript",
            Some("work"),
        ),
        (
            "fixture.tsx",
            "export const Work = () => <div />;",
            "TSX",
            Some("Work"),
        ),
        (
            "fixture.cs",
            "class Work { public void run() {} }",
            "C#",
            Some("run"),
        ),
        (
            "fixture.c",
            "int work(void) { return 1; }",
            "C",
            Some("work"),
        ),
        (
            "fixture.cpp",
            "int work() { return 1; }",
            "C++",
            Some("work"),
        ),
        (
            "fixture.rs",
            "pub fn work() -> bool { true }",
            "Rust",
            Some("work"),
        ),
        (
            "fixture.java",
            "class A { boolean work() { return true; } }",
            "Java",
            Some("work"),
        ),
        (
            "fixture.kt",
            "fun work(): Boolean = true\n",
            "Kotlin",
            Some("work"),
        ),
        (
            "fixture.gd",
            "extends Node\nfunc work():\n    pass\n",
            "GDScript",
            Some("work"),
        ),
        (
            "fixture.lua",
            "function work()\n    return true\nend",
            "Lua",
            Some("work"),
        ),
        (
            "fixture.html",
            "<script src=\"./fixture.js\"></script>",
            "HTML",
            None,
        ),
        (
            "fixture.css",
            ".item { color: blue; }",
            "CSS",
            Some(".item"),
        ),
        ("fixture.json", "{\"version\": 1}", "JSON", Some("version")),
        ("fixture.yaml", "region: local\n", "YAML", None),
        (
            "fixture.toml",
            "[workspace]\nname = \"code\"\n",
            "TOML",
            None,
        ),
        (
            "fixture.sql",
            "CREATE TABLE work (name text);",
            "SQL",
            Some("work"),
        ),
        (
            "fixture.prisma",
            "model Work {\n id Int @id\n}\n",
            "Prisma",
            Some("Work"),
        ),
    ];
    for (path, code, language, symbol) in fixtures {
        let index = analyze(path, code);
        assert_eq!(index.language, language);
        assert!(
            index.diagnostics.is_empty(),
            "{path}: {:?}",
            index.diagnostics
        );
        assert!(index.nodes.iter().any(|node| node.kind == "file"), "{path}");
        if let Some(symbol) = symbol {
            assert!(
                index.nodes.iter().any(|node| node.name == symbol),
                "{path}: {:?}",
                index.nodes
            );
        }
    }
}

fn project(sources: &[(&str, &str)]) -> BTreeMap<String, Analysis> {
    sources
        .iter()
        .map(|(path, code)| (path.to_string(), analyze(path, code)))
        .collect()
}

#[test]
fn resolves_scoped_imports_without_guessing_ambiguous_calls() {
    let files = project(&[
        ("a.py", "def start():\n    return True\n"),
        ("b.py", "def start():\n    return False\n"),
        (
            "entry.py",
            "from a import start as begin\n\ndef run():\n    return begin()\n",
        ),
        ("unknown.py", "def run():\n    return start()\n"),
        ("src/work.ts", "export const done = () => true;"),
        (
            "src/main.ts",
            "import { done as finish } from './work';\nfunction main() { return finish(); }",
        ),
    ]);
    let (edges, unresolved) = resolve(&files);
    for (source, target) in [("entry.py", "a.py"), ("src/main.ts", "src/work.ts")] {
        assert!(
            edges.iter().any(|edge| edge.kind == "call"
                && edge.evidence.path == source
                && edge.target.contains(target)
                && edge.confidence == Confidence::Resolved),
            "{source}: {edges:?}"
        );
    }
    assert!(unresolved
        .iter()
        .any(|reference| reference.evidence.path == "unknown.py" && reference.query == "start"));
}

#[test]
fn resolves_framework_routes_assets_models_and_commands() {
    let files = project(&[
        ("src/app/api/bookings/[id]/route.ts", "export async function POST() { return 'ok'; }"),
        ("src/booking.ts", "export function save() { return axios.post('/api/bookings/7'); }"),
        ("src/models.ts", "export function read() { return prisma.booking.findMany(); }"),
        ("prisma/schema.prisma", "model Booking {\n id Int @id\n}"),
        ("game/Assets/A.cs", "class A {}"),
        ("game/Assets/A.cs.meta", "guid: 8b5d377e40974aa59ecfb483224aafd9\n"),
        ("game/Assets/Test.unity", "script: {fileID: 1, guid: 8b5d377e40974aa59ecfb483224aafd9}"),
        ("desktop/src/main.rs", "#[tauri::command]\nfn save_media() {}"),
        ("desktop/ui.ts", "import { invoke } from '@tauri-apps/api/core';\nexport function run() { return invoke('save_media'); }"),
    ]);
    let (edges, _) = resolve(&files);
    for (kind, path) in [
        ("api_client", "src/booking.ts"),
        ("database", "src/models.ts"),
        ("asset", "game/Assets/Test.unity"),
        ("api_client", "desktop/ui.ts"),
    ] {
        assert!(
            edges
                .iter()
                .any(|edge| edge.kind == kind && edge.evidence.path == path),
            "{kind} in {path}: {edges:?}"
        );
    }
}

#[test]
fn malformed_source_keeps_file_and_available_definitions() {
    let result = analyze("script.py", "def good():\n    pass\n\ndef bad(\n");
    assert!(!result.diagnostics.is_empty());
    assert!(result.nodes.iter().any(|node| node.name == "good"));
}

#[test]
fn v040_resolves_rust_workspace_crates_tsconfig_paths_api_wrappers_and_typed_receivers() {
    let files = project(&[
        // 1. Rust Cargo workspace with cross-crate `::` call & `pub use` re-export
        ("crates/core/Cargo.toml", "[package]\nname = \"atlas-core\"\nversion = \"0.4.0\"\n"),
        ("crates/core/src/lib.rs", "pub mod query;\npub use crate::query::{build_context_pack};\n"),
        ("crates/core/src/query.rs", "pub fn build_context_pack() -> bool { true }\n"),
        ("apps/cli/src/mcp.rs", "pub fn run_mcp() -> bool {\n    atlas_core::build_context_pack()\n}\n"),
        // 2. tsconfig.json with JSONC comments, trailing comma, custom alias `@booking/*`,
        //    typed receiver `svc: BookingService`, and frontend API wrapper + template URL
        ("tsconfig.json", "{\n  // comment\n  \"compilerOptions\": {\n    \"baseUrl\": \".\",\n    \"paths\": {\n      \"@booking/*\": [\"packages/booking/src/*\",],\n    },\n  }\n}\n"),
        ("packages/booking/src/service.ts", "export class BookingService {\n  cancelNow(token: string) { return token; }\n}\n"),
        ("src/app/api/orders/cancel/route.ts", "import { BookingService } from '@booking/service';\nexport async function POST(svc: BookingService) {\n  return svc.cancelNow('tok');\n}\n"),
        ("src/components/api.ts", "export function apiPost(url: string) { return fetch(url); }\n"),
        ("src/components/my-booking.tsx", "import { apiPost } from './api';\nexport function sendCancel(action: string) {\n  apiPost('/api/orders/cancel');\n  return fetch(`/api/orders/${action}`, { method: 'POST' });\n}\n"),
    ]);
    let (edges, _) = resolve(&files);

    // Rust cross-crate `atlas_core::build_context_pack()` -> `crates/core/src/query.rs:build_context_pack`
    assert!(
        edges.iter().any(|e| e.kind == "call"
            && e.evidence.path == "apps/cli/src/mcp.rs"
            && e.target.contains("crates/core/src/query.rs")
            && e.target.ends_with("build_context_pack")),
        "Missing Rust cross-crate call edge: {edges:?}"
    );

    // tsconfig `@booking/service` + typed parameter `svc: BookingService` -> `BookingService.cancelNow`
    assert!(
        edges.iter().any(|e| e.kind == "call"
            && e.evidence.path == "src/app/api/orders/cancel/route.ts"
            && e.target.contains("packages/booking/src/service.ts")
            && e.target.ends_with("BookingService.cancelNow")
            && e.confidence == Confidence::Inferred),
        "Missing typed receiver method edge: {edges:?}"
    );

    // Frontend wrapper `apiPost('/api/orders/cancel')` AND template URL -> `route.ts`
    let ui_api_edges: Vec<_> = edges
        .iter()
        .filter(|e| {
            e.kind == "api_client"
                && e.evidence.path == "src/components/my-booking.tsx"
                && e.target
                    .contains("src/app/api/orders/cancel/route.ts")
        })
        .collect();
    assert!(
        ui_api_edges.len() >= 2,
        "Expected both wrapper and template API client edges from UI to route.ts, got: {ui_api_edges:?}"
    );
}
