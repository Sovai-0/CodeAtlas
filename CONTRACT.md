# CodeAtlas v0.6.2 Integration Contract

The Rust workspace uses `atlas-contract` (`SCHEMA_VERSION = 2`) and `atlas-engine` (`ANALYZER_VERSION = 4`) for persisted per-file facts and graph DTOs. All paths in facts use forward slashes and are project-relative. Lines are one-based, inclusive. Node IDs stay stable when lines move. Symbol nodes carry `signature`, `doc`, `sig_hash`, and `body_hash` metadata so AST-level symbol diffs and semantic embeddings avoid recomputation when line numbers shift.

## Analyzer (`atlas-engine`)

```rust
pub fn analyze(path: &str, source: &str) -> atlas_contract::Analysis;
pub fn resolve(files: &std::collections::BTreeMap<String, atlas_contract::Analysis>)
    -> (Vec<atlas_contract::Edge>, Vec<atlas_contract::Reference>);
```

Analyzes privacy-redacted content across 19 Tree-sitter grammars plus framework/manifest extractors. Established edge kinds: `contains`, `import`, `call`, `inherits`, `references`, `route`, `api_client`, `dataflow`, `database`, `test`, `asset`, `entry_point`, `external_dependency`. Confidence levels: `explicit`, `resolved`, `inferred`.

Database and dataflow edges from Prisma calls can carry an optional `operation` of `read` or `write`, with the call site in `evidence`. Without that field the operation is unknown. The revision stores an analyzer version. The next normal update of an older index reanalyzes the affected JavaScript and TypeScript files and publishes their graph in the same SQLite transaction. SQLite stays at schema v2.

## MCP Protocol (7 Consolidated Tools, ACF Default)

`codeatlas serve --project <root>` exposes 7 tools over stdio returning single-copy **Atlas Compact Format (ACF)** plain text by default (`format = "json"` optional):

| Tool | Purpose |
| --- | --- |
| `atlas_context` | Progressive `L0`–`L4` context builder (`L2` default, including a budget-guarded `[excerpt]` for the primary `[read]` window when `max_tokens >= 900`) with real `o200k_base` BPE token budgeter, adaptive relevance drop-off, session auto-delta, and project memory |
| `atlas_inspect` | Unified inspector (`mode`: `impact`, `flow`, `path` with `to`, `symbol`, `callers`, `callees`, `deps`, `tests`, `module`) |
| `atlas_search` | 5-signal Reciprocal Rank Fusion (Exact/Prefix Symbol + AST FTS5 BM25 + Local `multilingual-e5-small` INT8 ONNX + Graph Boost + Memory) |
| `atlas_delta` | AST symbol/signature/body/architecture/test diff since `since_rev` or verified `session_id` watermark |
| `atlas_memory` | Persistent `.codeatlas/memory/*.jsonl` (`decision`, `solved_bug`, `known_issue`, `convention`) with symbol anchor staleness verification |
| `atlas_handoff` | Cross-agent task & scoped context bundler (`T-XXX`) + `.codeatlas/runtime/locks.json` file lock coordination |
| `atlas_refresh` | Parallel incremental index & ONNX vector refresh |

`atlas_context` normally fits its ACF reply within `max_tokens`. If a positive budget cannot fit a useful result, it returns one target range without the usual sections. An exact path already present in the query is omitted from the text. If the caller needs the complete path, that single coordinate may exceed the budget. JSON exposes the same fallback as `compact_target` and reports the actual token count. A zero budget yields empty ACF.

For mixed implementation and test queries, `atlas_context` prioritizes implementation and keeps a relevant test when available. Task-oriented `L2` can trace up to two upstream and three downstream hops and show a separate diagnostic branch when the graph supports it. Test candidates based on search are marked `[candidate]`. The optional JSON `read_spans` field and ACF `[read]` list at most four windows of at most 25 lines each. Symbol coordinates in `node.span` retain their full ranges. ACF `[next]` identifies evidence gaps and gives the corresponding targeted lookup.

`atlas_context` uses process-local history per canonical project when `session_id` is omitted or blank. `[seen]` marks previously delivered detail. An identical, fresh repeat can return `repeat=1` with source windows. The freshness check includes files cited only in the chain. An explicit `session_id` keeps its persistent watermark and can still be passed to `atlas_delta`.

## Desktop Bridge (`apps/desktop` + `ui/`)

Single-instance Tauri v2 desktop app with tray click-to-show, global per-project `auto_update` persistence in `app_config_dir()/projects.json`, bundled `codeatlas` CLI/MCP binary, and bundled offline `models/multilingual-e5-small-int8/` ONNX resources.

`remove_project(root)` saves the list atomically before stopping the selected repository's watcher. It preserves the entire project directory, including the index, memory and settings. Legacy `deleteIndex: true` requests fail before any changes. Successful responses retain `deleted_index: false`. A failed list write leaves the selection and watchers intact.
