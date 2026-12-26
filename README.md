<div align="center">

<img src="apps/desktop/icons/icon.png" alt="CodeAtlas Logo" width="84" height="84" />

# CodeAtlas

**AST Code Graph, Smart Context Packer & Project Memory MCP Server for Coding Agents (Runs Locally)**

[![Release](https://img.shields.io/github/v/release/Sovai-0/CodeAtlas?label=release&color=166b83)](https://github.com/Sovai-0/CodeAtlas/releases)
[![Build](https://img.shields.io/github/actions/workflow/status/Sovai-0/CodeAtlas/build.yml?label=build)](https://github.com/Sovai-0/CodeAtlas/actions)
[![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-237557)](#30-second-quickstart)
[![Runtime](https://img.shields.io/badge/runtime-Local%20%C2%B7%20Offline%20ONNX-2d3544)](SECURITY.md)
[![License](https://img.shields.io/badge/license-Apache--2.0%20with%20Commons%20Clause-4c566a)](LICENSE)
[![CodeAtlas MCP server](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas/badges/score.svg)](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas)

**English** · [**Русский (README.ru.md)**](README.ru.md)

CodeAtlas provides local structural context for **OpenCode, Claude Code, OpenAI Codex, Antigravity, Cursor, Windsurf and VS Code**. Indexing and retrieval work offline without API keys.

<br />

<img src="docs/hero-banner.svg" alt="CodeAtlas Architecture & ACF Context Pack" width="100%" />

</div>

---

## Why CodeAtlas?

Modern coding agents re-send the entire conversation history (30,000–150,000+ tokens) on **every tool call**. When an agent does 8–15 blind `rg` searches and dumps whole 600-line files into context — especially on symptom queries or cross-lingual prompts where keywords don't match literal function names — it burns your token quota and misses cross-file side effects.

**CodeAtlas replaces blind grep loops with one local `atlas_context` call (~400–1,100 real `o200k_base` BPE tokens):**
- **AST-Aligned `[read]` Windows:** Exact `file:start-end` line ranges snapped to Tree-sitter function boundaries.
- **End-to-End `[chain]` & 1-Line `[proof]` Evidence:** Traces HTTP routes / UI wrappers -> business logic -> DB mutations -> existing integration tests, citing key guards and assertions inline.
- **5-Signal Hybrid + Offline Multilingual Semantic Search:** Combines exact identifier matching, SQLite FTS5 BM25, a **bundled quantized INT8 `multilingual-e5-small` ONNX model** (understand prompts in English, Russian, German, Chinese, Spanish, etc. against English code), 1-hop graph neighbors, and memory anchors via Reciprocal Rank Fusion (RRF).
- **Persistent Project Memory & Multi-Agent Handoff (`.codeatlas/memory/`):** Stores `decisions.jsonl`, `solved_bugs.jsonl`, and `conventions.json` with automatic symbol-signature staleness verification (`!verify:signature_changed`), plus AST session deltas (`atlas_delta`).
- **Set-and-Forget Global MCP Server:** One global `codeatlas serve` config works across all your repositories via `<cwd>` walking, umbrella multi-repo discovery, `MCP roots/list`, and the shared project registry — while exposing **`0` tools** in unindexed folders and never creating `.codeatlas/` unprompted.

### Measured Impact

[Historical CodeAtlas 0.4.3 results](VERIFICATION.md#historical-shell): 40–57% fewer exploratory shell commands in 18 Codex runs on three repositories. Reported shell stdout fell from 26.8 KB to 14.8 KB (about 45%). These figures cover shell activity only.

[CodeAtlas 0.5.0 results](VERIFICATION.md#paired-results) include all 12 Codex runs on one public repository. Both arms passed five of six checks. Of the five successful pairs, two used fewer total tokens with CodeAtlas and three used more. No price data was available.

[Retrieval benchmark](VERIFICATION.md#retrieval-baseline) · [Run the experiments](VERIFICATION.md#reproduce-metrics)

---

## 30-Second Quickstart

### 1. Install CodeAtlas
Download the latest prebuilt package for your OS from [**GitHub Releases**](https://github.com/Sovai-0/CodeAtlas/releases):

| Platform | Desktop App + Tray Watcher + CLI | Headless CLI + Offline ONNX Archive |
| --- | --- | --- |
| **Windows x64** | `CodeAtlas_<ver>_x64-setup.exe` | `codeatlas-windows-x64.zip` |
| **macOS (Apple Silicon)** | `CodeAtlas_<ver>_aarch64.dmg` | `codeatlas-macos-arm64.tar.gz` |
| **Linux x64** | `CodeAtlas_<ver>_amd64.deb` | `codeatlas-linux-x64.tar.gz` |

Both the Desktop installer and the portable archive bundle the `codeatlas` CLI/MCP binary **and** the offline INT8 `multilingual-e5-small` ONNX model — no Python or HuggingFace download required at runtime.

### 2. Index Your Repository
- **Remove from list** stops Desktop monitoring for the displayed path. The index, project memory and settings stay on disk. Add the same folder again to resume.
- Open a project and select **Manage project data… → Clear index only** to remove the SQLite database and its journals. This preserves memory, configuration, Git rules, exports and history. Select **Index** when ready to rebuild. The next revision continues from the retained manifest so old session shortcuts cannot hide rebuilt context.
- **Delete project data** shows the exact file list and active and archived memory counts. Review the files first. Choose a private folder outside the project and type `DELETE`. Desktop verifies an unencrypted memory backup before removing the listed files. The backup excludes settings, reports, session history and handoff tasks. Save those separately if needed. Unlisted files, Git rules, coordination lock files and directories remain.
- If SQLite is busy, close the other client and review again. Cleanup never forces a locked database closed. The optional **Also remove from list** action runs only after cleanup succeeds. If saving the list fails, the project stays available. For a missing folder use **Remove from list**.
- **Desktop App:** Launch **CodeAtlas**, click **+ Add repositories…** (`Ctrl+Click` / `Cmd+Click` to add multiple folders). CodeAtlas indexes up to 50 repositories into `<repo>/.codeatlas/index.db` and keeps watching file changes in real time from the system tray.
- To test the server, open a project and choose **Connect MCP → Check server**. Desktop runs its bundled CLI in that folder, checks the MCP handshake and lists tools. A recognized configuration alone does not verify the server. Codex may see zero tools without an index. Build the index or choose an indexed project.
- Desktop shows where its own PATH resolves `codeatlas`. Your client may use a different PATH. Existing entries are preserved. Resolve conflicts manually, then choose **Reload settings**. Restart the client, open a fresh session and ask “Use atlas_context to locate the entry point.” Desktop checks do not establish agent activity.
- **Or via Terminal CLI:**
  ```sh
  codeatlas --project /path/to/your-repo index
  ```

### Project memory and Git

New Git projects keep `.codeatlas/` local by default. At first initialization CodeAtlas asks Git for `info/exclude` and adds a rule scoped to the selected folder. Linked worktrees share this file. The rule applies to the same relative path in those worktrees. Existing projects keep their rules. Already tracked files stay tracked.

- In Desktop, expand **Project memory → Memory mode…**. Choose **Personal** to keep untracked notes local, **Shared** to allow specific files in Git, or **Disabled** to stop memory lookup and writes while keeping existing data. Restart older clients first. The local setting lives in `.codeatlas/runtime/memory-mode.json`. You can still export a backup while disabled. Handoff can finish with a warning and skip its automatic note. An explicit decision requires enabled memory.
- **Shared** covers entire files, including archived entries, author information and future writes. For a subset, export privately and copy only reviewed entries to a separate file. Preview the rule changes and check the tracked files. CodeAtlas verifies Git visibility after applying the rules. You decide whether to stage the project rules and selected files. Check again after switching branches or changing Git rules. Returning to Personal or Disabled leaves tracked files and repository history intact.
- Run `codeatlas memory status` in the project or expand **Project memory** in Desktop. Check the tracked and available counts before committing. The decisions probe checks `decisions.jsonl`. Individual files may have different rules.
- **Open memory folder** shows `.codeatlas/memory/`. Rebuilding the index cannot restore memory. Restart older Desktop and MCP processes before moving memory so all writers use the same lock.
- Use **Memory** to filter decisions, solved bugs, known issues and convention rules. Select an anchor to open indexed source. Editing text preserves existing anchor snapshots. After reviewing changed code, update the index and explicitly accept the new versions or replace the anchors.
- **Refresh** loads other writers' changes. A conflicting save keeps the draft for review. Decisions sharing an anchor may need review and are never merged automatically. **Archive** excludes a record from active context. Select **Archive** in the status filter to restore it or confirm permanent deletion. Export first if you may need a recovery copy.
- Convention rules store text only. Older builds may reject files or backups containing archived rules. Update all writers before archiving conventions. Architecture boundaries and preferred patterns are displayed read-only.
- In **Project memory → Export memory**, select a private folder outside the project. The verified, unencrypted JSON contains decisions, solved bugs, known issues, archived entries and conventions. Keep it out of Git. Source files, indexes, logs and agent settings are excluded.
- **Import memory** opens a preview. Use only trusted backups. Review each conflict and select **Keep current** or **Use incoming**. Conventions are compared as a single group. By default local-only entries stay in place. Select a folder for the automatic safety copy to start restoring. If the project has no index, build it afterwards.
- After an interruption, preview the same file again to finish, or import the safety copy to roll back. **Exact recovery** removes local-only items and uses every incoming version. Review these removals before continuing. Invalid or unsupported records block the restore.
- Without Git, or if the local rule fails, new folders get an internal ignore rule. If warned, check `git status --porcelain` and `git ls-files -- .codeatlas/memory` before staging anything.
- For builders that only read the project-root `.gitignore`, use **Preview .gitignore** and **Apply rule**, or run `codeatlas git-ignore`, review the path and diff, then run `codeatlas git-ignore --apply <token>` with the returned token. This appends `/.codeatlas/` to the project file. Review its effect on shared memory before committing it.

### 3. Connect Your Coding Agents
- **Desktop App:** Open **Connect Agents & CLI**. Choose **Connect** for one client or **Connect all detected** to register `codeatlas serve`. Adding the CLI to `PATH` and installing global instructions are separate actions.
- Review the recipients, paths and proposed edits. Uncheck any unwanted changes and choose **Apply selected**. Use **Copy** for manual setup. **Disconnect** removes an unchanged entry created by this installation. Remove project instructions from **Project instructions** and global blocks or PATH separately from **Connect Agents & CLI**.
- If reading settings fails or takes longer than 10 seconds, choose **Retry**. After a partial save, **Retry failed** previews only the failed writes. Closing the dialog leaves writes in progress.
- **Or via Terminal CLI:**
  ```sh
  # Auto-detect installed agents (OpenCode, Codex, Claude Code, Antigravity, Cursor, Windsurf, VS Code),
  # add `codeatlas` to your user PATH, and install global agent workflow rules:
  codeatlas setup --global-guide --add-path

  # Or target a specific client (non-destructive merge into existing config):
  codeatlas setup --client opencode
  codeatlas setup --client claude
  codeatlas setup --client codex
  ```

Use `codeatlas setup --client codex --dry-run` or `codeatlas disconnect --client codex --dry-run` to review one change. Replace `--dry-run` with `--apply TOKEN` to require the exact preview. Without either flag the command applies its own fresh plan immediately. Separate previews include `disconnect --global-guide codex --dry-run`, `disconnect --project-guide agents --dry-run` and `disconnect --path --dry-run`. Restart clients and refresh the terminal environment after changes.

Local ownership receipts live in the application configuration directory under `integrations/`. Keep them private. Older entries, manually changed sections and unsupported formats (including JSON with comments) can require manual review. Existing entries are never adopted on a repeated setup. PATH removal checks supported client configurations. Check other scripts and clients yourself before removing it.

`codeatlas uninstall --dry-run` lists integrations and retained data in registered projects. Include `--project DIR` for an extra project. Disconnect desired integrations separately, stop Desktop and MCP, then use the OS uninstaller or remove the portable folder. Project memory and indexes remain.

### Local MCP activity

On the Desktop home screen, **MCP activity → Enable logging** starts a local history for this OS profile. Recording is off by default. Restart older MCP servers once after updating. **Disable logging** stops writes across sessions using the same storage and keeps existing events. **Clear history** clears all projects and clients, including hidden rows.

The last 200 events contain the time, resolved project path, recognized client name from initialization, operation, duration and result code. Unrecognized client names are shown as unknown. The log excludes queries, arguments, code, responses, raw errors and environment values. Project paths can identify private projects. Keep the file private. CodeAtlas sends no activity data over the network.

Storage is local to the user in `%LOCALAPPDATA%/CodeAtlas/activity` on Windows, `~/Library/Application Support/CodeAtlas/activity` on macOS or `~/.local/state/codeatlas/activity` on Linux. Test profiles can override the base with `CODEATLAS_CONFIG_DIR`. Choose a local folder outside repositories.

Counts and median server time use retained tool calls in the selected period. Initialization, tool discovery and built-in diagnostics appear only in details. Activity shows observed calls, not connection status. A bounded background queue can skip events if storage stalls or a process stops abruptly. For a test, ask your agent to call `atlas_context` and show one file. It may choose another tool. Select a registered project and open **Diagnostics** to check the server.

### CLI diagnostics

Run `codeatlas status --project .` for the selected directory, published revision and UTC date, memory policy and Git visibility. Selection is `explicit` or `cwd`. A missing index produces a command or candidate paths. The CLI never silently switches projects. `auto_update` is the saved preference or null. Live `watcher` state remains `unknown`.

`codeatlas doctor` checks the executable, model files, index header, manifest and client settings. These checks do not load the model or validate every database page. Only `doctor --test-write` creates and removes a temporary file in the index directory (project root if absent). `codeatlas setup --verify --client codex` checks the trusted installation via MCP initialize and tools/list without installing anything. It rejects `--apply`, `--dry-run`, `--global-guide` and `--add-path`. A responding server can offer zero tools to Codex without an indexed workspace. This check cannot confirm real agent activity.

Pipes and redirected files default to one compact JSON result. Interactive terminals show summaries for index, update, stats, setup and diagnostics. Explicit `--format json` or `--format pretty` overrides this. Use `--format acf` for compact text on supported commands. `serve` reserves stdout for MCP. Use `codeatlas COMMAND --help` for examples.

Diagnostics return `ok`, `errors` and `hints`. Exit 0 indicates success, 1 a failed check or runtime error, 2 invalid command-line syntax. Preflight errors may only produce stderr. Optional missing or disabled clients are informational in doctor. Verification requires a recognized configuration and a responding server.

| Field | States |
|---|---|
| index.state | present, missing, ambiguous, invalid |
| model.state | present, missing |
| write.state | unknown, read_only, writable, error |
| clients[].state | recognized, missing, disabled, conflict, error |
| clients[].server.state (when probed) | responding, timeout, error |

---

## Manual MCP Configuration Reference

Every agent uses a **single global `codeatlas serve` entry** (no hardcoded `--project` path needed). Replace `<path-to-codeatlas>` with `codeatlas` (once added to `PATH`) or the full binary path.

<details open>
<summary><b>OpenCode</b> (<code>~/.config/opencode/opencode.json</code>)</summary>

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "codeatlas": {
      "type": "local",
      "command": ["codeatlas", "serve"],
      "enabled": true
    }
  }
}
```
</details>

<details>
<summary><b>Claude Code</b> (<code>~/.claude.json</code> or CLI)</summary>

```sh
claude mcp add --scope user --transport stdio codeatlas -- codeatlas serve
```

Or in `~/.claude.json`:
```json
{
  "mcpServers": {
    "codeatlas": {
      "type": "stdio",
      "command": "codeatlas",
      "args": ["serve"]
    }
  }
}
```
</details>

<details>
<summary><b>OpenAI Codex CLI &amp; Desktop</b> (<code>~/.codex/config.toml</code>)</summary>

```toml
[mcp_servers.codeatlas]
command = 'codeatlas'
args = ['serve']
```
</details>

<details>
<summary><b>Google Antigravity / Cursor / Windsurf / Claude Desktop</b></summary>

- **Antigravity:** `~/.gemini/antigravity/mcp_config.json`
- **Cursor:** `~/.cursor/mcp.json`
- **Windsurf:** `~/.codeium/windsurf/mcp_config.json`
- **Claude Desktop:** `%APPDATA%/Claude/claude_desktop_config.json` (Windows) or `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS)

```json
{
  "mcpServers": {
    "codeatlas": {
      "command": "codeatlas",
      "args": ["serve"]
    }
  }
}
```
</details>

<details>
<summary><b>VS Code / GitHub Copilot MCP</b> (<code>User/mcp.json</code>)</summary>

```json
{
  "servers": {
    "codeatlas": {
      "type": "stdio",
      "command": "codeatlas",
      "args": ["serve"]
    }
  }
}
```
</details>

### Agent Workflow Instructions (`AGENTS.md` / `CLAUDE.md` / `GEMINI.md`)

To teach agents to open with `atlas_context` and read `[read]` windows instead of running blind searches, install the marked `<!-- codeatlas:begin -->` block either per repository or globally:

```sh
# Per-repository (AGENTS.md, CLAUDE.md, or GEMINI.md):
codeatlas --project /path/to/repo install-guide --confirm agents

# Global user rules (~/.codex/AGENTS.md, ~/.claude/CLAUDE.md, ~/.config/opencode/AGENTS.md, ~/.gemini/GEMINI.md):
codeatlas install-guide --global --confirm detected
```

---

### Reproducible symbol vectors

Set `"stable_symbol_vectors": true` in the project's existing `.codeatlas/config.json` and run `codeatlas update`. This optional mode embeds each code symbol individually so neighboring passages cannot change its vector during incremental updates. It requires the local semantic model and semantic search. Switching either way regenerates symbol vectors once. Ranking, reading cost and indexing time can change. The default is `false` (batched). Memory embeddings are unchanged.

## The 7 MCP Tools

CodeAtlas deliberately keeps its MCP surface compact (**7 tools**) so tool schemas never bloat your agent's system prompt:

| Tool | Purpose |
| --- | --- |
| **`atlas_context`** | **Primary turn-1 tool.** Builds progressive `L0`–`L4` task context under a strict `o200k_base` BPE budget (`[read]`, `[chain]`, `[proof]`, `[focus]`, `hub:N` blast radius, recalled `[memory]`, and session delta). |
| **`atlas_inspect`** | Deep-dive a symbol, route, file, or module: execution trace (`mode="flow"`), shortest structural path `A <-> B` (`mode="path"` with `to`), blast radius (`"impact"`), `"callers"`, `"callees"`, `"deps"`, `"tests"`, or `"symbol"`. |
| **`atlas_search`** | Fast 5-signal hybrid RRF search (`"all"`, `"symbol"`, or `"semantic"`) without dumping raw file blobs. |
| **`atlas_delta`** | Returns only AST symbol, signature, architecture, and test changes since a revision or agent session watermark. |
| **`atlas_memory`** | Record, search, list, or archive persistent project notes (`decision`, `solved_bug`, `known_issue`, `convention`) anchored to live code symbols. |
| **`atlas_handoff`** | Create, claim, and complete scoped multi-agent subtasks (`T-001`) with file lock conflict tracking across agents. |
| **`atlas_refresh`** | Incrementally re-scan changed files (`mtime + size` stat-skip + parallel Rayon AST + ONNX batching). |

---

## Supported Languages & Framework Intelligence

- **Code & Systems (Tree-sitter AST + Cross-File Resolution):**
  - **TypeScript / TSX & JavaScript / JSX** — ES modules, barrel re-exports (`export * from`), JSONC `tsconfig.json` `paths` & `baseUrl`, Next.js App Router & Server Actions, frontend `fetch` / API route wrappers (`apiPost('/api/...')` -> `route.ts`), typed receiver calls, Vitest/Jest/Playwright test links.
  - **Rust** — Multi-crate Cargo workspaces (`::` cross-crate calls, `use` trees, `pub use` / `pub mod` re-exports, Tauri `#[tauri::command]` bindings, `#[test]` links).
  - **Go** — `go.mod` packages, same-package sibling files, typed receiver methods `func (s *Store) Method(...)`, function-wide short-var type inference (`s := pkg.NewStore(...)`), `http.HandleFunc` routes, `*_test.go`.
  - **Python** — Relative & package imports, `__init__.py` re-exports, FastAPI routes, `pytest` / `unittest`.
  - **Java, Kotlin & C#** — Packages/namespaces, same-package static & instance `ClassName.method()` resolution, OOP class-to-method `[chain]` bridging, `.csproj` project references, Gradle dependencies.
  - **C / C++**, **SQL & Prisma Schemas** (model reads/writes inferred across services), **Bash / Shell** (`#` shebangs, `source`), **PowerShell** (`Import-Module`), **HLSL & GLSL Shaders**.
- **DevOps, Config & Markup Extractors:**
  - `Dockerfile`, `Caddyfile`, `systemd` (`.service`, `.timer`, `.socket`, `.mount`), `.ini` / `.properties`, `.xml`, `.toml`, `.yaml`, `.json`, `.html`, `.css`, `.md`, Windows `.cmd` / `.bat`, and extensionless `#!` scripts.

---

## First-Run Notes (SmartScreen, Gatekeeper & Checksums)

CodeAtlas releases are built transparently on GitHub Actions and include a `SHA256SUMS.txt` manifest on every release.

- **Checksum Verification:**
  - Windows (PowerShell): `Get-FileHash .\CodeAtlas_*_x64-setup.exe -Algorithm SHA256`
  - macOS / Linux: `shasum -a 256 codeatlas-*`
- **Windows SmartScreen:** Open-source builds are not EV-signed yet. If Windows SmartScreen appears on first launch, click **More info** -> **Run anyway**.
- **macOS Gatekeeper:** After dragging `CodeAtlas.app` to `/Applications`, clear the quarantine attribute once if macOS blocks opening an unsigned app:
  ```sh
  xattr -cr /Applications/CodeAtlas.app
  ```

---

## Build from Source

```sh
# 1. Stage the quantized INT8 multilingual-e5-small ONNX model (~118 MB)
python scripts/stage_model.py

# 2. Install UI dependencies & verify TypeScript + Vite production bundle
npm --prefix ui ci
npm --prefix ui run build

# 3. Run all Rust workspace unit & integration tests
cargo test --workspace --locked

# 4. Build release CLI/MCP server & run end-to-end 7-tool stdio MCP smoke test
cargo build --release --locked -p codeatlas
python scripts/smoke.py target/release/codeatlas

# 5. (Optional) Build native desktop installer (.exe / .dmg / .deb)
npm --prefix ui run desktop -- build
```

---

## Privacy, Security & License

- **Glama MCP Directory & Online Inspector:** Browse CodeAtlas's 7-tool MCP schema and quality score on the [Glama MCP Server Directory](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas), or inspect MCP protocol payloads online with [Glama MCP Inspector](https://glama.ai/mcp/inspector).
- **Local & Redacted by Default:** No telemetry, no external network requests, automatic `.env` / key / token redaction before indexing, and strict symlink traversal protection. See [`SECURITY.md`](SECURITY.md) for details.
- **License:** Licensed under the **Apache License, Version 2.0 with Commons Clause License Condition v1.0** ([`LICENSE`](LICENSE) · [`NOTICE`](NOTICE) · [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)).
  You and your company are completely free to use, modify, fork, and redistribute CodeAtlas internally or publicly with attribution — you simply may not rebrand and sell CodeAtlas itself as a commercial product or paid hosted service.
