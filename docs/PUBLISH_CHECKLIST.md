# Public Launch & MCP Directory Submission Checklist

Once the repository visibility is switched to **Public**, use the ready-to-paste entries below to list CodeAtlas across the major MCP directories and agent communities.

## 1. `punkpeye/awesome-mcp-servers` (PR under *Coding Agents / Developer Tools*)
```markdown
- [CodeAtlas](https://github.com/Sovai-0/CodeAtlas) 🦀 🏠 🍎 🪟 🐧 - 100% local polyglot Tree-sitter AST code graph, real `o200k_base` BPE context packer (`[read]`, `[chain]`, `[proof]`), persistent project memory, and bundled offline multilingual ONNX semantic search (`multilingual-e5-small` INT8) with 1-click setup for OpenCode, Claude Code, Codex, Antigravity, Cursor, and Windsurf.
```

## 2. Official MCP Registry (`modelcontextprotocol/registry`)
`server.json` at the repository root is pre-formatted for `mcp-publisher`:
```sh
mcp-publisher login github
mcp-publisher publish
```

## 3. Glama.ai / Smithery.ai / PulseMCP
Submit repository URL:
`https://github.com/Sovai-0/CodeAtlas`

## 4. Launch Post Summary (Reddit `r/ClaudeAI`, `r/LocalLLaMA`, OpenCode / Cursor Discord, Hacker News `Show HN`)
- **Title:** `Show HN: CodeAtlas – Local AST graph, BPE context packer & offline multilingual ONNX MCP server for coding agents`
- **Key Points:**
  - Zero cloud calls or API keys: Rust workspace + SQLite FTS5 + bundled quantized INT8 `multilingual-e5-small` ONNX model + background OS file watcher (`notify`).
  - Replaces 5–15 blind `rg` + full-file read turns with a single `atlas_context` (`L2`, ~400–1,100 BPE tokens) returning AST-aligned `[read]` windows, end-to-end execution `[chain]`, 1-line `[proof]` evidence, shortest-path `A <-> B`, and target tests.
  - 1-click `codeatlas setup` for **OpenCode, Claude Code, Codex, Antigravity, Cursor, Windsurf, and VS Code**.
