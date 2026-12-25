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
<a id="historical-shell"></a>

### Historical shell activity

CodeAtlas 0.4.3, 18 Codex runs across three repositories. The original published exploratory shell command counts were 7 → 3 (57% fewer), 5 → 3 (40%) and 4 → 2 (50%). Separately, reported shell stdout fell from 26.8 KB to 14.8 KB (about 45%). Only the published aggregates are available for this comparison. The complete original logs could not be verified. These numbers do not measure session tokens or cost.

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

## Retrieval baseline

Windows x64, CodeAtlas 0.5.0, isolated Git snapshots, local ONNX, L2, 1500 tokens, o200k_base. One run per snapshot. Values within each cell follow case order in [the original suite](scripts/agent_bench.py) or [the holdout](scripts/metrics_holdout.json). Read BPE counts suggested source ranges with overlaps removed. ACF counts the returned context. A path hit alone cannot establish correct line coverage.

| Snapshot | Focus hits | Focus or read | ACF by case | Total ACF | Read BPE by case |
|---|---|---|---|---:|---|
| b73b5ee | 7/7 | 7/7 | 489, 513, 353, 161 | 1516 | 870, 1239, 781, 203 |
| 5e835fd | 5/7 | 6/7 | 372, 513, 353, 173 | 1411 | 966, 1221, 781, 220 |
| 70f661b | 6/7 | 6/7 | 489, 513, 341, 167 | 1510 | 885, 1221, 781, 211 |
| 70f661b holdout | 4/6 | 5/6 | 384, 260, 290, 363 | 1297 | 935, 716, 845, 469 |

Keep the suite hashes starting with `b098c55092e3` and `27dd950ac095` separate. The original score counts distinct expected paths in pack items. At 5e835fd, the budget query still recommends reading query/mod.rs but drops it from focus. The desktop removal task expects core/lib.rs even after removal stopped deleting project data. Swapping only desktop main.rs from 09adbe7 into b73b5ee reproduced 5/7. Restoring the old file in 5e835fd restored 7/7. Both CLI builds reproduced the snapshot difference. Keep this historical case unchanged for comparison.

On the same indexed copy of 70f661b, all eight ACF responses matched byte for byte between the original CLI and the instrumented CLI. Separate clean-copy runs both measured 6/7 and 1510 BPE for the original suite (ripgrep excerpts 1/7 and 4799 BPE). The isolated benchmark includes a one-file incremental probe before the queries.

A separate one-file fixture with memory returned identical ACF before and after instrumentation at budgets 0, 1, 120 and 1500 (0, 7, 116 and 116 used tokens). Budget 1 retained the single compact coordinate. A repeat was marked unchanged until the file was edited.

## Paired results

One pair per task on public CodeAtlas 70f661b (switch from 5e835fd), Windows x64, CodeAtlas 0.5.0, codex-cli 0.174.0, gpt-6-astra low. Each arm used an independent copy and fresh ephemeral session, read-only, 180 s timeout, six calls requested, Atlas budget 1200. Backend caching was uncontrolled. [Prompts and scoring](scripts/paired_metrics.py) require completion, path and line citations and task-specific strings. This is a check of answers, with no agent edits or automatic proof of line correctness.

| Task | Arm | Pass | Input | Cached within input | Output | Total | MCP incl. Atlas | Atlas | Shell | ACF BPE | Seconds |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| symptom | control | no | 92624 | 83476 | 400 | 93024 | 0 | 0 | 2 | 0 | 20.797 |
| symptom | atlas | no | 138521 | 126896 | 927 | 139448 | 2 | 2 | 2 | 479 | 47.64 |
| symbol | atlas | yes | 118141 | 112973 | 395 | 118536 | 4 | 1 | 0 | 296 | 30.844 |
| symbol | control | yes | 134856 | 124408 | 357 | 135213 | 5 | 0 | 0 | 0 | 31.047 |
| cross | control | yes | 114133 | 93425 | 369 | 114502 | 5 | 0 | 0 | 0 | 24.641 |
| cross | atlas | yes | 99061 | 93195 | 421 | 99482 | 4 | 1 | 0 | 275 | 26.547 |
| switch | atlas | yes | 124077 | 115775 | 528 | 124605 | 6 | 1 | 0 | 449 | 37.172 |
| switch | control | yes | 122333 | 114525 | 477 | 122810 | 5 | 0 | 0 | 0 | 31.594 |
| single | control | yes | 73350 | 70213 | 312 | 73662 | 2 | 0 | 0 | 0 | 21.657 |
| single | atlas | yes | 75586 | 71678 | 290 | 75876 | 2 | 1 | 0 | 201 | 27.344 |
| grep | atlas | yes | 94510 | 90957 | 223 | 94733 | 3 | 1 | 0 | 355 | 22.89 |
| grep | control | yes | 72696 | 70180 | 181 | 72877 | 2 | 0 | 0 | 0 | 19.703 |

Both arms passed 5/6. Native shell approval failed on both symptom runs (stdout unavailable). Both arms used the same MCP file reader on the remaining tasks (zero shell stdout bytes). Two branch setup errors occurred before any model call. Those slots ran after setup was fixed. The table follows scheduled order. Some runs overlapped other work, so wall times are descriptive only.

| Median [min, max], six per arm | Control | Atlas |
|---|---:|---:|
| total_tokens | 103763 [72877, 135213] | 109009 [75876, 139448] |
| uncached_input_tokens | 8478 [2516, 20708] | 5517 [3553, 11625] |
| output_tokens | 363 [181, 477] | 408 [223, 927] |
| wall_s | 23.149 [19.703, 31.594] | 29.094 [22.89, 47.64] |
| mcp | 3.5 [0, 5] | 3.5 [2, 6] |
| acf_bpe | 0 [0, 0] | 325.5 [201, 479] |

Including failures, total tokens were 612088 control and 652680 Atlas. Successful pairs alone used 519064 and 513232 respectively. Atlas used fewer total tokens twice and more three times. Prices were unavailable. This sample cannot establish general savings.

Index preparation is separate from session time. Cold index median 14.195 s (9.937–15.906, six copies), five no-op updates median 0.047 s (0.047–0.063), one branch update 2.078 s. Index directory size ranged from 14663109 to 14966182 bytes. The seven generic tool definitions occupied 6897 bytes or 1602 BPE as compact JSON. Client-specific prompt overhead is unknown.

## Reproduce metrics

Use Python 3.10+, Git, ripgrep and the local ONNX model. Run from the repository root with a private output directory outside the checkout. Keep raw reports, logs and copies local. Use the same release binary for comparisons. The recorded live binary SHA-256 was `f157a06ff58be20b07e1e62decee6015fac7eb9bc45af253555d90f547be5828`.

```sh
cargo build --locked --release -p codeatlas
cargo build --locked --release -p atlas-core --example measure_bpe
python scripts/agent_bench.py target/release/codeatlas --rev 70f661b --out ../baseline.json
python scripts/agent_bench.py target/release/codeatlas --rev 70f661b --suite scripts/metrics_holdout.json --out ../holdout.json
```

Repeat with the other revisions in the table. On Windows append `.exe` to executable paths. The following separate experiment requires Codex CLI. **Adding --live spends quota and sends public source to the model** (up to 12 runs). Omit that flag for a dry run. Keep it out of CI.

```sh
python scripts/paired_metrics.py --work ../private-runs --binary target/release/codeatlas --model gpt-6-astra --live
python scripts/session_report.py ../private-runs --counter target/release/examples/measure_bpe --server target/release/codeatlas --out ../summary.json
```

For known rates add `--prices UNCACHED CACHED OUTPUT` per million tokens to the report command. To view the summary in Desktop, copy only the reviewed summary to the indexed project's `.codeatlas/metrics/agent_benchmark.json`.

## Historical retrieval & BPE token benchmark summary

Measured on isolated clean copies (`max_tokens = 1500`, `L2` ACF vs `ripgrep` baseline):

| Repository Profile | Files | Symbols | ONNX Vectors | Cold Index (+ONNX) | No-op `update` | CodeAtlas Recall | `rg` Baseline Recall | CodeAtlas BPE Tokens | `rg` BPE Tokens |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **CodeAtlas** (Rust + TS/React) | 58 | 660 | 452 | 6.67 s | **39 ms** | **7 / 7 (100%)** | 1 / 7 (14%) | 2,900 – 4,644 | 4,366 |
| **Native Desktop Client** (C++ + TS + Python) | 61 | 310 | 160 | 2.79 s | **42 ms** | **4 / 5 (80%)** | 0 / 5 (0%) | **2,799 (−47.9%)** | 5,371 |
| **SaaS Booking Monolith** (Next.js + TS + Prisma) | 1,247 | 9,134 | 5,897 | 68.38 s | **94 ms** | **15 / 15 (100%)** | 0 / 15 (0%) | **6,987 (−21.5% vs `rg`, −70.4% vs v0.1 JSON)** | 8,895 |
