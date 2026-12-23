# CodeAtlas Verification & Benchmark Notes

## Release 0.5.0 — Universal 1-Click MCP Setup, Dynamic `roots/list` + Shared Registry, Global Agent Guides & Cross-Platform Packaging

1. **Universal MCP Workspace Auto-Resolution ([apps/cli/src/mcp.rs](apps/cli/src/mcp.rs), [crates/core/src/registry.rs](crates/core/src/registry.rs)):**
   - Added cross-platform shared project registry (`projects.json` in `%APPDATA%/local.codeatlas.desktop` on Windows, `~/Library/Application Support/local.codeatlas.desktop` on macOS, `$XDG_CONFIG_HOME/local.codeatlas.desktop` on Linux) shared between Desktop and CLI (`codeatlas index` / `codeatlas serve`).
   - Dynamic `MCP roots/list` resolution in `codeatlas serve` without stale sticky root caching when an IDE switches workspaces, plus short-name `project` resolution across `<cwd>` child repositories, MCP client roots, and registered repositories.
   - Preserves strict zero-tool silence (`0` tools) for `codex-mcp-client` in unindexed folders without MCP roots, never creating `.codeatlas/` unprompted.
2. **1-Click Multi-Agent Config Installer (`codeatlas setup` & Desktop "Connect Agents"):**
   - Safely configures `codeatlas serve` in each agent's native config schema without overwriting user settings: **OpenCode** (`~/.config/opencode/opencode.json`), **Codex** (`~/.codex/config.toml`), **Claude Code** (`~/.claude.json`), **Antigravity** (`~/.gemini/antigravity/mcp_config.json`), **Cursor** (`~/.cursor/mcp.json`), **Windsurf** (`~/.codeium/windsurf/mcp_config.json`), and **VS Code** (`mcp.json`).
3. **Global Agent Guide Mode (`--global`) & CLI `PATH` Setup:**
   - `codeatlas install-guide --global --confirm <codex|claude|opencode|gemini|all>` and Desktop UI `Project / Global` toggle manage marked `<!-- codeatlas:begin -->...<!-- codeatlas:end -->` workflow blocks in `~/.codex/AGENTS.md`, `~/.claude/CLAUDE.md`, `~/.config/opencode/AGENTS.md`, and `~/.gemini/GEMINI.md`.
   - `codeatlas path --install` adds the CLI directory to user `PATH` on Windows (`HKCU\Environment\Path`) and symlinks `~/.local/bin/codeatlas` on macOS/Linux.
4. **Cross-Platform Verification:**
   - Verified `cargo fmt --all -- --check`, Rust workspace unit & integration tests, TypeScript UI build, and 7-tool MCP stdio protocol smoke suite on both **Windows x64** and **Linux x64 (WSL 2)**.

---

## Release 0.4.3 — Go / Shell / PowerShell / Shader / DevOps Analyzers, Live Embedding Progress, `[memory]` Quota & OOP Method Resolution

1. **Polyglot AST & DevOps Analyzers (`ANALYZER_VERSION = 3` in `crates/engine`):**
   - Added Tree-sitter grammars and cross-file symbol resolvers for **Go** (`go.mod`, same-package sibling files, typed receiver methods `func (s *Store) Reserve(...)`, function-wide short-var type propagation `s := budget.NewStore(...)`, HTTP `HandleFunc` routes, `*_test.go`), **Bash / Shell**, **PowerShell**, and native **HLSL / GLSL** shaders.
   - Added `#!` shebang detection for extensionless scripts (`python`, `bash`/`sh`/`zsh`, `pwsh`, `node`, `tsx`) plus structured DevOps/config extractors (`systemd` units, `Dockerfile`, `Caddyfile`, `.ini`/`.properties`, `.csproj`/`.xml`, `.gradle`, `.cmd`/`.bat`).
   - Added same-package static `ClassName.method()` resolution for Java, Kotlin, and C# without requiring explicit import statements.
2. **Search Calibration, Live ONNX Progress & `[memory]` Token Quota:**
   - Anti-hijack hybrid search calibration prevents zero-overlap semantic neighbors from outranking multi-term lexical hits.
   - Live `embedding M/N` batch progress streaming across CLI and Desktop UI.
   - `~28%` BPE token quota on `[memory]` in compact `L1`–`L4` context packs + OOP class-only query method targeting (`CastManager SpellRegistry` resolves active methods for `[chain]` and `[read]`).
3. **Live Headless Agent A/B Evaluation (18 live Codex runs across 3 repositories):**
   - On zero-filename symptom tasks (cross-lingual Russian symptom -> English TypeScript/Go/Java codebases up to `1,190` files), CodeAtlas `0.4.3` reduced shell exploration commands by **40%–57%** (`7 -> 3`, `5 -> 3`, `4 -> 2`) and cut raw shell stdout volume by **45%** (`26.8 KB -> 14.8 KB`).

---

## Release 0.4.2 — Umbrella Multi-Repo Discovery, Root `.gitignore` Hygiene & Long-Query Identifier Boost

1. **Nested Child Repository Auto-Discovery ([apps/cli/src/mcp.rs](apps/cli/src/mcp.rs)):**
   - Breadth-first discovery up to `3` levels below `<cwd>` exposes all 7 MCP tools in multi-repo umbrella workspaces (e.g. `workspace/repos/*`), accepts short repo names or relative paths in `project`, and avoids sticky caching across sibling repositories.
2. **Automatic `.gitignore` & `.git/info/exclude` Protection ([crates/core/src/exports.rs](crates/core/src/exports.rs)):**
   - Ensures `.codeatlas/` is ignored in root `.gitignore` (preserving `CRLF`/`LF`) and `/.codeatlas/` in `.git/info/exclude` so `git status` stays clean and bundlers (such as Next.js 16 Turbopack) never scan live SQLite `.codeatlas/index.db-shm` WAL files.
3. **Identifier Boost in Verbose Queries:**
   - `camelCase` / `snake_case` identifiers are boosted and FTS5-matched across symbol names, signatures, fields, and function bodies so 12–15 word multi-topic queries keep exact code anchors in `[focus]`.

---

## Release 0.4.1 — Concurrent Multi-Repository Background Watching

- Replaced single active watcher with a concurrent session manager (`BTreeMap<String, ActiveSession>`, up to `50` watched repositories simultaneously) with `notify::RecommendedWatcher` per repository and a serialized `update_gate` to prevent Rayon/ONNX contention during simultaneous branch switches.

---

## Release 0.4.0 — First-Turn `[proof]` Evidence, Shortest-Path `A <-> B`, Hub Topology & Static Resolver v2

- Added `[proof]` single-line source evidence (guards, DB mutations, test assertions), AST-aligned `[read]` windows for medium functions (`25..=45` lines), `hub:N` blast-radius badges, weighted Dijkstra shortest-path `A <-> B` (`mode="path"` with `to`), `L0` architectural `[subsystems]` + `[hubs]`, and Static Resolver v2 (Rust multi-crate Cargo workspaces, JSONC `tsconfig.json` `paths`, frontend HTTP route wrappers, and typed receiver methods).

---

## Retrieval & BPE Token Benchmark Summary (`scripts/agent_bench.py`, `o200k_base`)

Measured on isolated clean copies (`max_tokens = 1500`, `L2` ACF vs `ripgrep` baseline):

| Repository Profile | Files | Symbols | ONNX Vectors | Cold Index (+ONNX) | No-op `update` | CodeAtlas Recall | `rg` Baseline Recall | CodeAtlas BPE Tokens | `rg` BPE Tokens |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **CodeAtlas** (Rust + TS/React) | 58 | 660 | 452 | 6.67 s | **39 ms** | **7 / 7 (100%)** | 1 / 7 (14%) | 2,900 – 4,644 | 4,366 |
| **Native Desktop Client** (C++ + TS + Python) | 61 | 310 | 160 | 2.79 s | **42 ms** | **4 / 5 (80%)** | 0 / 5 (0%) | **2,799 (−47.9%)** | 5,371 |
| **SaaS Booking Monolith** (Next.js + TS + Prisma) | 1,247 | 9,134 | 5,897 | 68.38 s | **94 ms** | **15 / 15 (100%)** | 0 / 15 (0%) | **6,987 (−21.5% vs `rg`, −70.4% vs v0.1 JSON)** | 8,895 |
