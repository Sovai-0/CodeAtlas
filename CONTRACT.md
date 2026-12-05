# CodeAtlas v0.3.3 Integration Contract

The Rust workspace uses `atlas-contract` (`SCHEMA_VERSION = 2`) for persisted per-file facts and graph DTOs. All paths in facts use forward slashes and are project-relative. Lines are one-based, inclusive. Node IDs stay stable when lines move. Symbol nodes carry `signature`, `doc`, `sig_hash`, and `body_hash` metadata so AST-level symbol diffs and semantic embeddings avoid recomputation when line numbers shift.

## Analyzer (`atlas-engine`)

```rust
pub fn analyze(path: &str, source: &str) -> atlas_contract::Analysis;
pub fn resolve(files: &std::collections::BTreeMap<String, atlas_contract::Analysis>)
    -> (Vec<atlas_contract::Edge>, Vec<atlas_contract::Reference>);
```

Analyzes privacy-redacted content across 19 Tree-sitter grammars plus framework/manifest extractors. Established edge kinds: `contains`, `import`, `call`, `inherits`, `references`, `route`, `api_client`, `dataflow`, `database`, `test`, `asset`, `entry_point`, `external_dependency`. Confidence levels: `explicit`, `resolved`, `inferred`.

## MCP Protocol (7 Consolidated Tools, ACF Default)

`codeatlas serve --project <root>` exposes 7 tools over stdio returning single-copy **Atlas Compact Format (ACF)** plain text by default (`format = "json"` optional):

| Tool | Purpose |
| --- | --- |
| `atlas_context` | Progressive `L0`–`L4` context builder (`L2` default) with real `o200k_base` BPE token budgeter, adaptive relevance drop-off, session auto-delta, and project memory |
| `atlas_inspect` | Unified inspector (`mode`: `impact`, `flow`, `symbol`, `callers`, `callees`, `deps`, `tests`, `module`) |
| `atlas_search` | 5-signal Reciprocal Rank Fusion (Exact/Prefix Symbol + AST FTS5 BM25 + Local `multilingual-e5-small` INT8 ONNX + Graph Boost + Memory) |
| `atlas_delta` | AST symbol/signature/body/architecture/test diff since `since_rev` or verified `session_id` watermark |
| `atlas_memory` | Persistent `.codeatlas/memory/*.jsonl` (`decision`, `solved_bug`, `known_issue`, `convention`) with symbol anchor staleness verification |
| `atlas_handoff` | Cross-agent task & scoped context bundler (`T-XXX`) + `.codeatlas/runtime/locks.json` file lock coordination |
| `atlas_refresh` | Parallel incremental index & ONNX vector refresh |

`atlas_context` normally fits its ACF reply within `max_tokens`. If a positive budget cannot fit a useful result, it returns one target range without the usual sections. An exact path already present in the query is omitted from the text. If the caller needs the complete path, that single coordinate may exceed the budget. JSON exposes the same fallback as `compact_target` and reports the actual token count. A zero budget yields empty ACF.

For mixed implementation and test queries, `atlas_context` prioritizes implementation and keeps a directly matching test when available. It expands execution chains for exact symbol lookups and explicit flow requests with a matching execution symbol.

## Desktop Bridge (`apps/desktop` + `ui/`)

Single-instance Tauri v2 desktop app with tray click-to-show, global per-project `auto_update` persistence in `app_config_dir()/projects.json`, safe `remove_project(root, deleteIndex)` stopping `notify` watchers, bundled `codeatlas` CLI/MCP binary, and bundled offline `models/multilingual-e5-small-int8/` ONNX resources.
