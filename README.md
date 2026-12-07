# CodeAtlas v0.3.4 — AI Context Operating System

CodeAtlas is a local context, memory, and multi-agent coordination layer for **Codex, Antigravity, and Claude Code**. The desktop app, CLI, and MCP server share one Rust engine, SQLite v2 index, real `o200k_base` BPE token budgeter, and bundled offline multilingual ONNX semantic model (`multilingual-e5-small` INT8) — zero API keys or cloud calls required.

## Run & Build

```sh
python scripts/stage_model.py
npm --prefix ui ci
cargo test --locked
cargo build --release -p codeatlas --locked
npm --prefix ui run desktop -- build --bundles nsis
```

The Windows installer bundles `codeatlas-desktop`, `codeatlas` (CLI + MCP stdio server), the local embedding model, and the WebView2 offline installer. Left-click the tray icon to restore the window, or use **Remove** on a project to stop watching and optionally clean up `.codeatlas/`.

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
Without `--project`, the server checks its working directory and its parents up to the nearest Git root for `.codeatlas/index.db`. If it finds an index, it names the workspace in its MCP greeting. Codex launches the server in the chat's workspace and receives an empty tool list for unindexed folders. Start a new chat after indexing a folder for the first time. Other clients can pass the absolute path of an indexed workspace as `project` on the first tool call or supply MCP roots. Tool calls never create an index for an unindexed project.

### Antigravity / Claude Code (`mcp_config.json`)
```json
{
  "mcpServers": {
    "codeatlas": {
      "command": "/path/to/CodeAtlas/target/release/codeatlas.exe",
      "args": ["serve", "--project", "/path/to/repo"]
    }
  }
}
```
*(Or click **Copy MCP JSON / Copy Codex TOML** directly inside the CodeAtlas desktop sidebar.)*

For existing projects, use the desktop guide installation action again or run `codeatlas --project /path/to/repo install-guide --confirm agents` (`claude` for `CLAUDE.md`). The action replaces the marked CodeAtlas guide in place. Start a new agent chat to load the updated guide.

## Core Capabilities

- **Progressive Context (`L0`–`L4`) & ACF Serialization**. Start with the `[read]` windows in `L2`. The `[chain]` section cites indexed calls, evidence of data reads or writes, and a relevant test when available. `[focus]` gives symbol boundaries. MCP remembers delivered context within the current server process and workspace. Supply `session_id` when you need a persistent session.
- **5-Signal Hybrid + Offline Multilingual Semantic Search:** Combines indexed symbol lookup, AST-aware FTS5 BM25, local INT8 `multilingual-e5-small` embeddings, 1-hop graph propagation, and memory anchors via Reciprocal Rank Fusion (RRF).
- **Persistent Project Memory (`.codeatlas/memory/`):** Stores `decisions.jsonl`, `solved_bugs.jsonl`, `known_issues.jsonl`, and `conventions.json` (Git-ready via auto-generated `.codeatlas/.gitignore`) with automatic **symbol anchor staleness checks**.
- **AST Symbol Delta & Agent Handoff (`T-XXX`):** Tracks verified session watermarks, computes symbol-level signature/body diffs, and packages scoped tasks + boundary contracts + file locks across Codex, Antigravity, and Claude Code.

## Benchmarks

Run `python scripts/smoke.py target/release/codeatlas.exe` for protocol verification and `python scripts/agent_bench.py target/release/codeatlas.exe` for isolated multi-repository indexing, recall, and BPE token savings benchmarks.
