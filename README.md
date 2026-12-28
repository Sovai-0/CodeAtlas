# CodeAtlas

English · [Русский](README.ru.md)

[![Release](https://img.shields.io/github/v/release/Sovai-0/CodeAtlas?label=release&color=1f6feb)](https://github.com/Sovai-0/CodeAtlas/releases/latest)
[![License](https://img.shields.io/badge/license-Apache--2.0%20%2B%20Commons%20Clause-2ea043)](LICENSE)
[![CodeAtlas MCP server](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas/badges/score.svg)](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas)

CodeAtlas helps your coding agent find the lines that answer a question. Indexing, search and the embedding model run locally without an API key. Your agent may send retrieved context to its provider.

**[Download the latest stable release](https://github.com/Sovai-0/CodeAtlas/releases/latest)** · [What changed in 0.6.2](CHANGELOG.md#en)

“When is shipping free?” → `shipping.py:1–4` → the agent reads the condition and verifies that an order of 50 or more returns 0.

![Desktop Context with the ParcelDemo sample](docs/first-context.png)

## Installation and upgrade to 0.6.2

This guide covers **0.6.2**. Check the version on the release page before installing. Choose Desktop for the graph and guided setup, or the portable CLI for terminal use.

| Platform | Desktop | Portable CLI |
|---|---|---|
| Windows x64 | [EXE](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/CodeAtlas_0.6.2_x64-setup.exe) | [ZIP](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/codeatlas-windows-x64.zip) |
| macOS Apple Silicon (arm64) | [DMG](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/CodeAtlas_0.6.2_aarch64.dmg) | [tar.gz](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/codeatlas-macos-arm64.tar.gz) |
| Linux x64 (Debian / Ubuntu) | [DEB](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/CodeAtlas_0.6.2_amd64.deb) | [tar.gz](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/codeatlas-linux-x64.tar.gz) |

Before opening the file, compare its SHA256 with [SHA256SUMS.txt](https://github.com/Sovai-0/CodeAtlas/releases/latest/download/SHA256SUMS.txt). Use `Get-FileHash FILE -Algorithm SHA256` in PowerShell, `shasum -a 256 FILE` on macOS or `sha256sum FILE` on Linux. Replace FILE with the download name. If SmartScreen or Gatekeeper blocks a build, stop and verify its origin and checksum. Keep OS protection enabled.

Ask questions in multiple languages, including English and Russian. Desktop starts in Russian on Russian systems and English otherwise. Change it in **Settings → Language / Язык**. Source analysis includes Python, Rust, JS/TS, Go, Java, Kotlin, C# and C++. Framework coverage varies. Verify dynamic dispatch against source.

**Desktop.** Closing the window keeps enabled watchers running. Reopen from the tray or launch CodeAtlas again. Use **Quit** to stop watchers and exit. The first tray hint can be dismissed permanently.

To add several folders, hold Ctrl (Cmd on macOS) while selecting them and use the folder confirmation button. In the Windows 11 picker, pressing Enter on a multi-selection sometimes reported an invalid folder name. Confirming with the button worked. For keyboard access to a graph, use **Graph search**, **Select node** and **Select relationship**.

<details>
<summary>Source languages and analysis limits</summary>

- Code & Systems (Tree-sitter AST + Cross-File Resolution):
  - TypeScript / TSX & JavaScript / JSX — ES modules, barrel re-exports (`export * from`), JSONC `tsconfig.json` `paths` & `baseUrl`, Next.js App Router & Server Actions, frontend `fetch` / API route wrappers (`apiPost('/api/...')` -> `route.ts`), typed receiver calls, Vitest/Jest/Playwright test links.
  - Rust — Multi-crate Cargo workspaces (`::` cross-crate calls, `use` trees, `pub use` / `pub mod` re-exports, Tauri `#[tauri::command]` bindings, `#[test]` links).
  - Go — `go.mod` packages, same-package sibling files, typed receiver methods `func (s *Store) Method(...)`, function-wide short-var type inference (`s := pkg.NewStore(...)`), `http.HandleFunc` routes, `*_test.go`.
  - Python — Relative & package imports, `__init__.py` re-exports, FastAPI routes, `pytest` / `unittest`.
  - Java, Kotlin & C# — Packages/namespaces, same-package static & instance `ClassName.method()` resolution, OOP class-to-method `[chain]` bridging, `.csproj` project references, Gradle dependencies.
  - C / C++, SQL & Prisma Schemas (model reads/writes inferred across services), Bash / Shell (`#` shebangs, `source`), PowerShell (`Import-Module`), HLSL & GLSL Shaders.
- DevOps, Config & Markup Extractors:
  - `Dockerfile`, `Caddyfile`, `systemd` (`.service`, `.timer`, `.socket`, `.mount`), `.ini` / `.properties`, `.xml`, `.toml`, `.yaml`, `.json`, `.html`, `.css`, `.md`, Windows `.cmd` / `.bat`, and extensionless `#!` scripts.

</details>

> **Upgrading from 0.5.0?** Quit Desktop, stop MCP servers and copy `.codeatlas/memory/` outside the project. In the old Desktop, uncheck **Delete .codeatlas folder in repo** before removing a project. Update Desktop and the CLI together, check the executable path in your client and restart it.

## Desktop

1. Choose **Repositories → + Add repositories…** and select the project root. Wait for indexing, then choose **Open graph → Context**. Enter a function name, select **Build** and check the suggested lines against the source.
2. Open **Agents**, choose your client and select **Connect**. Review the path and edits, then choose **Apply selected**. Adding the CLI to PATH and installing agent instructions are optional.
3. Restart the client, open the indexed folder and start a new chat. Ask “Call `atlas_context` for shipping_fee, read the suggested lines and show which file and condition determine the fee.” Substitute a name from your project. Verify the tool call in the client and compare the answer with the source.

**First steps** tracks the index, the latest **Check server** response and a recorded agent call separately. **Skip** hides the guide. **Show first steps** brings it back. A configured entry or a successful server probe does not establish agent use. Logging is off by default. To see calls, enable **Activity → Enable logging** before testing. Only successful calls from recognized clients for this project count here. The local log stores metadata, excluding query text and code. Disable logging or clear history separately.

### Managing repositories

Desktop keeps up to 50 projects. Adding folders beyond that limit shows the skipped paths and keeps existing entries. Search by name or full path. Pin projects or group them by parent folder. The last revision shows files added, modified and removed at indexing time. Database size refers to `index.db`.

**All visible** replaces the selection with filtered results. **All projects** includes hidden rows. Check the count before pausing, resuming or updating. **Update all** always covers the whole list. A manual update preserves a pause. The checkbox stores your preference and the badge shows the current state. Use **Retry watcher** after a startup failure or **Project actions → Remove from list** for an unavailable folder.

**Graph.** Select a node to explore callers, tests and potential impact. Enter two targets to search the index in either direction up to six hops. Back restores selection and camera position. Named views store filters and a center node. PNG exports can reveal private names, so review them before sharing.

## Portable CLI

Extract the entire archive and keep `models` beside the executable. Run these commands in the project root, replacing the sample installation path and symbol. No PATH change is required.

```powershell
$atlas = "C:\Tools\codeatlas-windows-x64\codeatlas.exe"
& $atlas index
& $atlas context shipping_fee --format acf
& $atlas setup --client codex --dry-run
```

```sh
atlas="$HOME/tools/codeatlas-linux-x64/codeatlas"  # macOS: codeatlas-macos-arm64
"$atlas" index
"$atlas" context shipping_fee --format acf
"$atlas" setup --client codex --dry-run
```

Review the preview and repeat setup without `--dry-run` only to apply it. Then follow Desktop step 3. In the rest of this guide, replace `codeatlas` with the same executable path if needed.

## Check the connection

- Expect a file and line range from `codeatlas context shipping_fee --format acf`. Run `codeatlas status`, `codeatlas doctor` and, after configuring Codex, `codeatlas setup --verify --client codex`. Look for a responding server and seven tools in an indexed project. `codeatlas serve` waits for MCP on standard input.
- A server can respond with zero tools in Codex when it cannot locate an indexed workspace. Check the executable, enabled client entry and working folder. After indexing, reconnect or restart and open a fresh chat.
- From a subfolder, specify the root with `codeatlas --project .. context shipping_fee --format acf` if it is one level up. To pin a server, use `codeatlas --project "/absolute/project" serve`. With multiple roots, pass the absolute `project` path on each tool call. A unique repository name also works.

## Your data and removal

Indexing creates `.codeatlas/` in the selected root. Before staging changes, inspect `git status --short` and `git ls-files -- .codeatlas`. Never assume older notes are private. Keep a separate copy of `.codeatlas/memory/` with all writers stopped. Rebuilding the index cannot recover notes.

New Git projects use a local exclude rule. **Project memory → Memory mode…** offers Personal, Shared and Disabled. Sharing includes whole selected files and future writes. Switching back does not remove tracked history. Use **Export memory** outside the repository, then **Import memory** to preview conflicts and restore. The backup is unencrypted.

Use **Disconnect** or preview `codeatlas disconnect --client codex --dry-run` and apply with `--apply TOKEN` using the preview token. Review optional PATH and instruction changes separately. For a manually edited entry, back up the client configuration and remove only the CodeAtlas entry. Restart the client and verify its tools disappeared. **Project actions → Remove from list** keeps data. For explicit cleanup open the project, expand **Project tools** on narrow screens, then use **Project actions → Manage project data…**. Run `codeatlas uninstall --dry-run` for an inventory. Quit Desktop and stop MCP before uninstalling or deleting the portable directory. Project data, backups, logs and client settings can remain.

The project sidebar offers **Stable symbol vectors**. Switching modes triggers a one-time vector refresh. Default batching is retained for existing projects. Individual processing reduces sensitivity to batch composition and can change ranking, indexing time and token use.

<details>
<summary>Local data, Git rules and recovery</summary>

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
- For bundlers that only inspect the root `.gitignore`, choose **Preview .gitignore**, then **Apply rule** (or run `codeatlas git-ignore` and apply with `codeatlas git-ignore --apply <token>`). Verify how `/.codeatlas/` affects shared memory before committing.

### Local MCP activity

In Desktop, **Activity → Enable logging** starts a local history for this OS profile. Recording is off by default. Restart older MCP servers once after updating. **Disable logging** stops writes across sessions using the same storage and keeps existing events. **Clear history** clears all projects and clients, including hidden rows.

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

### Reproducible symbol vectors

Set `"stable_symbol_vectors": true` in the project's existing `.codeatlas/config.json` and run `codeatlas update`. This optional mode embeds each code symbol individually so neighboring passages cannot change its vector during incremental updates. It requires the local semantic model and semantic search. Switching either way regenerates symbol vectors once. Ranking, reading cost and indexing time can change. The default is `false` (batched). Memory embeddings are unchanged.

</details>

<details>
<summary>Manual MCP configuration</summary>

Use the full executable path instead of `codeatlas` if it is outside PATH.

<details>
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

</details>

<details>
<summary>Seven MCP tools and search architecture</summary>

| Tool | Purpose |
| --- | --- |
| `atlas_context` | Primary turn-1 tool. Builds progressive `L0`–`L4` task context with a target `o200k_base` BPE budget (`[excerpt]`, `[read]`, `[chain]`, `[proof]`, `[focus]`, `hub:N` blast radius, recalled `[memory]`, and session delta). |
| `atlas_inspect` | Deep-dive a symbol, route, file, or module: execution trace (`mode="flow"`), shortest structural path `A <-> B` (`mode="path"` with `to`), blast radius (`"impact"`), `"callers"`, `"callees"`, `"deps"`, `"tests"`, or `"symbol"`. |
| `atlas_search` | Fast 5-signal hybrid RRF search (`"all"`, `"symbol"`, or `"semantic"`) without dumping raw file blobs. |
| `atlas_delta` | Returns only AST symbol, signature, architecture, and test changes since a revision or agent session watermark. |
| `atlas_memory` | Record, search, list, or archive persistent project notes (`decision`, `solved_bug`, `known_issue`, `convention`) anchored to live code symbols. |
| `atlas_handoff` | Create, claim, and complete scoped multi-agent subtasks (`T-001`) with file lock conflict tracking across agents. |
| `atlas_refresh` | Incrementally re-scan changed files (`mtime + size` stat-skip + parallel Rayon AST + ONNX batching). |

At a tiny positive budget a single coordinate can exceed the limit. A zero budget returns empty ACF.

![CodeAtlas](docs/hero-banner.svg)

</details>

<details>
<summary>Measurements and limitations</summary>

[Historical CodeAtlas 0.4.3 results](VERIFICATION.md#historical-shell): 40–57% fewer exploratory shell commands in 18 Codex runs on three repositories. Reported shell stdout fell from 26.8 KB to 14.8 KB (about 45%). These figures cover shell activity only.

[CodeAtlas 0.5.0 results](VERIFICATION.md#paired-results) include all 12 Codex runs on one public repository. Both arms passed five of six checks. Of the five successful pairs, two used fewer total tokens with CodeAtlas and three used more. No price data was available.

[Retrieval benchmark](VERIFICATION.md#retrieval-baseline) · [Run the experiments](VERIFICATION.md#reproduce-metrics)

</details>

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
python scripts/smoke.py target/release/codeatlas  # Windows: target/release/codeatlas.exe

# 5. (Optional) Build native desktop installer (.exe / .dmg / .deb)
npm --prefix ui run desktop -- build
```

## Security and license

[Security](SECURITY.md) · [License](LICENSE) · [Notice](NOTICE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
