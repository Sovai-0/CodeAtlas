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
        (
            "fixture.go",
            "package demo\ntype Store struct{}\nfunc (s *Store) Work() bool { return true }\n",
            "Go",
            Some("Work"),
        ),
        (
            "fixture.sh",
            "#!/usr/bin/env bash\nwork_now() {\n  echo ok\n}\n",
            "Shell",
            Some("work_now"),
        ),
        (
            "fixture.ps1",
            "function Invoke-Work {\n  return $true\n}\n",
            "PowerShell",
            Some("Invoke-Work"),
        ),
        (
            "fixture.hlsl",
            "float4 PSMain(float2 uv : TEXCOORD0) : SV_Target { return float4(uv, 0.0, 1.0); }\n",
            "HLSL",
            Some("PSMain"),
        ),
        ("fixture.vsh", "void main() {}\n", "GLSL", Some("main")),
        (
            "pack.mcmeta",
            "{\"pack\": {\"pack_format\": 34}}",
            "JSON",
            Some("pack"),
        ),
        (
            "deploy",
            "#!/usr/bin/env bash\nrun_deploy() {\n  echo go\n}\n",
            "Shell",
            Some("run_deploy"),
        ),
        (
            "healthchecks",
            "#!/usr/bin/env python3\ndef check_all():\n    return True\n",
            "Python",
            Some("check_all"),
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
        ("src/app/api/public/my-booking/cancel/route.ts", "import { BookingService } from '@booking/service';\nexport async function POST(svc: BookingService) {\n  return svc.cancelNow('tok');\n}\n"),
        ("src/components/api.ts", "export function apiPost(url: string) { return fetch(url); }\n"),
        ("src/components/my-booking.tsx", "import { apiPost } from './api';\nexport function sendCancel(action: string) {\n  apiPost('/api/public/my-booking/cancel');\n  return fetch(`/api/public/my-booking/${action}`, { method: 'POST' });\n}\n"),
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
            && e.evidence.path == "src/app/api/public/my-booking/cancel/route.ts"
            && e.target.contains("packages/booking/src/service.ts")
            && e.target.ends_with("BookingService.cancelNow")
            && e.confidence == Confidence::Inferred),
        "Missing typed receiver method edge: {edges:?}"
    );

    // Frontend wrapper `apiPost('/api/public/my-booking/cancel')` AND template URL -> `route.ts`
    let ui_api_edges: Vec<_> = edges
        .iter()
        .filter(|e| {
            e.kind == "api_client"
                && e.evidence.path == "src/components/my-booking.tsx"
                && e.target
                    .contains("src/app/api/public/my-booking/cancel/route.ts")
        })
        .collect();
    assert!(
        ui_api_edges.len() >= 2,
        "Expected both wrapper and template API client edges from UI to route.ts, got: {ui_api_edges:?}"
    );
}

#[test]
fn v043_resolves_go_modules_same_package_siblings_receiver_methods_and_systemd_devops() {
    let files = project(&[
        ("go.mod", "module personal-lab\n\ngo 1.24\n\nrequire github.com/mattn/go-sqlite3 v1.14.22\n"),
        (
            "internal/budget/store.go",
            "package budget\n\ntype Store struct {\n\tpath string\n}\n\nfunc NewStore(path string) *Store {\n\treturn &Store{path: path}\n}\n\nfunc (s *Store) Reserve(mb int) bool {\n\treturn mb > 0\n}\n",
        ),
        (
            "cmd/labd/watchdog.go",
            "package main\n\nfunc startWatchdog() bool {\n\treturn true\n}\n",
        ),
        (
            "cmd/labd/main.go",
            "package main\n\nimport \"personal-lab/internal/budget\"\n\nfunc main() {\n\tstartWatchdog()\n\ts := budget.NewStore(\"lab.db\")\n\ts.Reserve(512)\n}\n",
        ),
        (
            "deploy/catalog.sh",
            "#!/usr/bin/env bash\nload_catalog() {\n  echo catalog\n}\n",
        ),
        (
            "deploy/control.sh",
            "#!/usr/bin/env bash\nsource ./deploy/catalog.sh\nrun_control() {\n  load_catalog\n}\n",
        ),
        (
            "deploy/personal-lab-gateway@.service",
            "[Unit]\nDescription=Gateway\n[Service]\nExecStart=/usr/local/lib/personal-lab/control.sh\n",
        ),
        (
            "deploy/personal-lab-gateway.timer",
            "[Unit]\nDescription=Timer\n[Timer]\nUnit=personal-lab-gateway@prod.service\n",
        ),
    ]);
    let (edges, _) = resolve(&files);

    // 1. Go cross-package call `budget.NewStore` -> `internal/budget/store.go:NewStore`
    assert!(
        edges.iter().any(|e| e.kind == "call"
            && e.evidence.path == "cmd/labd/main.go"
            && e.target.contains("internal/budget/store.go")
            && e.target.ends_with("NewStore")),
        "Missing Go cross-package NewStore call edge: {edges:?}"
    );
    // 2. Go typed receiver method call `s.Reserve(512)` -> `Store.Reserve`
    assert!(
        edges.iter().any(|e| e.kind == "call"
            && e.evidence.path == "cmd/labd/main.go"
            && e.target.contains("internal/budget/store.go")
            && e.target.ends_with("Store.Reserve")),
        "Missing Go typed receiver Store.Reserve call edge: {edges:?}"
    );
    // 3. Go same-package sibling call `startWatchdog()` -> `cmd/labd/watchdog.go:startWatchdog`
    assert!(
        edges.iter().any(|e| e.kind == "call"
            && e.evidence.path == "cmd/labd/main.go"
            && e.target.contains("cmd/labd/watchdog.go")
            && e.target.ends_with("startWatchdog")),
        "Missing Go same-package sibling call edge: {edges:?}"
    );
    // 4. Shell `source ./deploy/catalog.sh` + `load_catalog` function call
    assert!(
        edges.iter().any(|e| e.kind == "call"
            && e.evidence.path == "deploy/control.sh"
            && e.target.contains("deploy/catalog.sh")
            && e.target.ends_with("load_catalog")),
        "Missing Shell cross-script function call edge: {edges:?}"
    );
    // 5. Systemd `.timer -> @.service -> control.sh`
    assert!(
        edges.iter().any(|e| e.kind == "import"
            && e.evidence.path == "deploy/personal-lab-gateway.timer"
            && e.target.contains("deploy/personal-lab-gateway@.service")),
        "Missing Systemd timer -> template service edge: {edges:?}"
    );
    assert!(
        edges.iter().any(|e| e.kind == "references"
            && e.evidence.path == "deploy/personal-lab-gateway@.service"
            && e.target.contains("deploy/control.sh")),
        "Missing Systemd service ExecStart -> control.sh edge: {edges:?}"
    );
}
