# CodeAtlas v0.2.2 — AI Context Operating System

CodeAtlas is a local context, memory, and multi-agent coordination layer for **Codex, Antigravity, and Claude Code**. The desktop app, CLI, and MCP server share one Rust engine, SQLite v2 index, real `o200k_base` BPE token budgeter, and bundled offline multilingual ONNX semantic model (`multilingual-e5-small` INT8) — zero API keys or cloud calls required.

## Run & Build

```sh
python scripts/stage_model.py
npm --prefix ui ci
cargo test --locked
cargo build --release -p codeatlas --locked
npm --prefix ui run desktop -- build --bundles nsis
```

The installer bundles `codeatlas-desktop`, `codeatlas` (CLI + MCP stdio server), and `models/multilingual-e5-small-int8/` in one offline package. Left-click the tray icon to restore the window; use **Remove** on any project to stop watching and optionally clean up `.codeatlas/`.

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
Without `--project` the server auto-detects the indexed workspace per chat (working directory → `project` tool argument → MCP roots). In folders without `.codeatlas/index.db` it tells the agent not to use CodeAtlas and never creates an index.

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

## Core Capabilities

- **Progressive Context (`L0`–`L4`) & ACF Serialization:** `L2` (default) delivers file aliases (`F1`), symbol signatures (`S1`), exact line spans, call/test edges, and project memory in ~350–900 BPE tokens without duplicating raw source snippets.
- **5-Signal Hybrid + Offline Multilingual Semantic Search:** Combines indexed symbol lookup, AST-aware FTS5 BM25, local INT8 `multilingual-e5-small` embeddings, 1-hop graph propagation, and memory anchors via Reciprocal Rank Fusion (RRF).
- **Persistent Project Memory (`.codeatlas/memory/`):** Stores `decisions.jsonl`, `solved_bugs.jsonl`, `known_issues.jsonl`, and `conventions.json` (Git-ready via auto-generated `.codeatlas/.gitignore`) with automatic **symbol anchor staleness checks**.
- **AST Symbol Delta & Agent Handoff (`T-XXX`):** Tracks verified session watermarks, computes symbol-level signature/body diffs, and packages scoped tasks + boundary contracts + file locks across Codex, Antigravity, and Claude Code.

## Benchmarks

Run `python scripts/smoke.py target/release/codeatlas.exe` for protocol verification and `python scripts/agent_bench.py target/release/codeatlas.exe` for isolated multi-repository indexing, recall, and BPE token savings benchmarks.
