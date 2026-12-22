# CodeAtlas v0.4.3 — AI Context Operating System

CodeAtlas is a 100% local context, graph intelligence, memory, and multi-agent coordination layer for **Codex, Antigravity, and Claude Code**. The desktop app, CLI, and 7-tool stdio MCP server share one Rust engine, SQLite v2 index, real `o200k_base` BPE token budgeter, and bundled offline multilingual ONNX semantic model (`multilingual-e5-small` INT8) — zero API keys or cloud calls required.

## Quick Workflow (Desktop + Codex)

1. Open `codeatlas-desktop.exe` and click **+ Add repositories…** (supports `Ctrl+Click` multi-folder selection).
2. All added repositories (up to 50 simultaneously) are indexed locally into `<repo>/.codeatlas/index.db` (automatically adding `.codeatlas/` to the repository's `.gitignore` and `.git/info/exclude` so Git trees stay clean and bundlers like Next.js Turbopack never scan live SQLite WAL files) and stay watched in real time via OS filesystem notifications (`notify`) while the app is open or minimized to the Windows system tray.
3. Open a Codex chat directly inside any indexed repository folder (or inside an umbrella workspace folder containing multiple indexed child repositories) — the global `codeatlas serve` entry automatically detects `.codeatlas/index.db`, exposes the 7 MCP tools, and guides the agent to start with `atlas_context` and read the cited `[read]` windows.

## Run & Build

```sh
python scripts/stage_model.py
npm --prefix ui ci
cargo test --workspace --locked
cargo build --release -p codeatlas --locked
npm --prefix ui run desktop -- build --bundles nsis
```

The slim Windows NSIS installer (~100 MiB, WebView2 bootstrapper) bundles `codeatlas-desktop.exe`, `codeatlas.exe` (CLI + MCP stdio server), and the local quantized INT8 embedding model. Closing the window hides CodeAtlas to the system tray so background watchers keep updating all enabled repositories; left-click the tray icon to restore the dashboard, or use **Remove** on a repository to stop watching and optionally delete `.codeatlas/`.

## CLI & MCP Configuration

```sh
codeatlas --project /path/to/repo index
codeatlas --project /path/to/repo --format acf context "почему слетает авторизация" --level L2
codeatlas --project /path/to/repo --format acf flow refreshAccessToken
codeatlas --project /path/to/repo --format acf delta --session codex-1
```

### Codex (`~/.codex/config.toml`, one global entry)
```toml
[mcp_servers.codeatlas]
command = 'C:\Users\<you>\AppData\Local\CodeAtlas\codeatlas.exe'
args = ['serve']
```
Without `--project`, the server checks its working directory and parent directories up to the nearest Git root for `.codeatlas/index.db`; if none is found directly, it also auto-discovers indexed child repositories up to 3 directory levels below `<cwd>` (for umbrella workspaces such as `Workspace/Repo/*`, accepting short repository names or relative paths in `project` without sticky cross-repo caching). In completely unindexed folders it returns an empty tool list and never creates `.codeatlas/` behind your back. Start a new chat (or restart Codex) after indexing a folder for the first time.

### Antigravity / Claude Code (`mcp_config.json`)
```json
{
  "mcpServers": {
    "codeatlas": {
      "command": "C:/Users/<you>/AppData/Local/CodeAtlas/codeatlas.exe",
      "args": ["serve", "--project", "/path/to/repo"]
    }
  }
}
```
*(Or click **Copy MCP JSON / Copy Codex TOML** directly inside the CodeAtlas desktop sidebar.)*

Optionally, click **Add block** (`AGENTS.md` / `CLAUDE.md`) in the desktop sidebar or run `codeatlas --project /path/to/repo install-guide --confirm agents` (`claude` for `CLAUDE.md`) to install or refresh the marked CodeAtlas workflow rules in place.

## Core Capabilities

- **Language & DevOps Universality (`ANALYZER_VERSION = 3`), Live Embedding Progress, `[memory]` Quota & OOP Method Resolution (`v0.4.3`):**
  - Full Tree-sitter AST analysis & cross-file resolution for **Go** (`go.mod` packages, same-package siblings, typed receiver methods `func (s *Store) Reserve(...)`, HTTP routes, `*_test.go`), **Shell / Bash**, **PowerShell**, and native **HLSL / GLSL** shaders, plus automatic `#!` shebang detection for extensionless scripts and structured DevOps/config extractors (`systemd` `.service`/`.timer`/`.socket`/`.mount`, `Dockerfile`, `Caddyfile`, `.ini`/`.properties`, `.csproj`/`.xml`, `.gradle`, `.cmd`/`.bat`, `.mcmeta`).
  - Anti-hijack hybrid search calibration (prevents zero-overlap semantic vector neighbors from displacing strong multi-term lexical hits), static/same-package `ClassName.method()` call resolution for Java/Kotlin/C#, and OOP class-only query method targeting (automatically resolving active member methods for `[chain]` bridging and `[read]` spans).
  - Live `embedding M/N` progress bar during ONNX symbol vectorization and a `~28%` token quota on `[memory]` in compact `L1`–`L4` budgets so recalled notes never starve code focus or micro-proofs.
- **Umbrella Multi-Repository MCP Auto-Discovery, Root `.gitignore` Hygiene & Long-Query Identifier Boost (`v0.4.2`):**
  - Automatically discovers nested indexed child repositories up to 3 levels deep inside umbrella workspaces (e.g. `Workspace/Repo/*`), exposes all 7 MCP tools to Codex, accepts short repository names or relative paths in `project`, and avoids sticky cross-repo caching when `project` is omitted.
  - Automatically ensures `.codeatlas/` is listed in the repository's `.gitignore` and `.git/info/exclude` (preserving `CRLF`/`LF` without duplicates) so `git status` stays clean and bundlers like Next.js 16 Turbopack never scan live `.codeatlas/index.db-shm` WAL files during `next build`.
  - Prioritizes and resolves exact `camelCase` / `snake_case` code identifiers (across symbol names, signatures, fields, and function bodies) so 12–15 word multi-topic queries never drown out specific identifiers, plus adds post-`git merge` / `stale=1` refresh hints.
- **Concurrent Multi-Repository Background Watching (`v0.4.1`):** Watches up to 50 repositories in parallel (`notify::RecommendedWatcher` per repository) with automatic catch-up checks on startup and a serialized `update_gate` queue that prevents CPU and ONNX contention during simultaneous updates or branch switches.
- **Progressive Context (`L0`–`L4`), `[proof]` Evidence & AST-Aligned `[read]` (`v0.4.0`):**
  - `L2` packs include `[read]` windows (snapped to exact AST function boundaries for medium functions and adaptive windows for large ones), `[chain]` execution paths from entrypoints/routes down to DB reads/writes and relevant tests, `[proof]` single-line source evidence (guards, mutations, test assertions), and `[focus]` symbol boundaries (`hub:N` blast-radius badges and `<- impact` caller sites on edit queries).
  - `L0` provides an architectural map of `[subsystems]` dependencies and high-centrality `[hubs]` (God Nodes).
- **Weighted Shortest-Path Graph Bridging (`A ↔ B`):** Bi-directional / weighted Dijkstra pathfinding automatically bridges two symbols inside `atlas_context` and via optional `to` (`mode = "path"`) in `atlas_inspect` while keeping the MCP surface strictly at **7 tools** (`atlas_context`, `atlas_inspect`, `atlas_search`, `atlas_delta`, `atlas_memory`, `atlas_handoff`, `atlas_refresh`).
- **Static Resolver v2 (`ANALYZER_VERSION = 2`):** Resolves Rust multi-crate Cargo workspaces (`::` cross-crate calls, `use` trees, `pub use` / `pub mod` re-exports), custom `tsconfig.json` / `jsconfig.json` `compilerOptions.paths` & `baseUrl` (JSONC), frontend HTTP wrappers & template URLs (`apiPost('/api/...')`, `` `/api/items/${id}` `` → `route.ts`), Prisma mutations, and typed receiver method calls (`svc: BookingService` → `BookingService.method`).
- **5-Signal Hybrid + Offline Multilingual Semantic Search:** Combines exact/identifier symbol matching, AST-aware FTS5 BM25, local INT8 `multilingual-e5-small` embeddings (supporting cross-lingual Russian/English symptom queries), 1-hop graph propagation, and memory anchors via Reciprocal Rank Fusion (RRF).
- **Persistent Project Memory & Agent Handoff (`.codeatlas/memory/`):** Stores Git-friendly `decisions.jsonl`, `solved_bugs.jsonl`, `known_issues.jsonl`, and `conventions.json` with symbol anchor staleness checks, session watermarks (`atlas_delta`), and scoped multi-agent handoffs (`T-XXX`).

## Verification & Benchmarks

- Protocol smoke test (all 7 MCP tools): `python scripts/smoke.py target/release/codeatlas.exe`
- Retrieval recall & BPE token benchmark: `python scripts/agent_bench.py target/release/codeatlas.exe`
- Reproducible live Codex A/B harness: `python scripts/live_codex_ab.py` (detailed release verification notes in [VERIFICATION.md](VERIFICATION.md))
