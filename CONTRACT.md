# CodeAtlas integration contract

The Rust workspace uses `atlas-contract` for persisted per-file facts and graph DTOs. All paths in facts use forward slashes and are project-relative. Lines are one-based, inclusive. Node IDs stay stable when lines move. Edge kinds and node kinds use lowercase snake_case. Evidence is the source location, and a human-readable reason accompanies each edge. Unresolved links are references and aren't edges. Cross-file links resolve when a static rule establishes a unique target. Role hints and naming conventions are inferred.

## Analyzer

The `atlas-engine` crate owns syntax queries and resolution. Expose:

```rust
pub fn analyze(path: &str, source: &str) -> atlas_contract::Analysis;
pub fn resolve(files: &std::collections::BTreeMap<String, atlas_contract::Analysis>)
    -> (Vec<atlas_contract::Edge>, Vec<atlas_contract::Reference>);
```

Analyze redacted content. Return a file node for each analyzed file, including fallback text. Analysis contains local edges and pending references. resolve returns only derived edges and unresolved references. Prefer indexed lookup of targets. Use established kinds `contains`, `import`, `call`, `inherits`, `references`, `route`, `api_client`, `dataflow`, `database`, `test`, `asset`, `entry_point`. Provide tests that exercise representative languages and ambiguous calls.

## Desktop bridge

Frontend lives in `ui/`. Desktop bridge is maintained separately. All invoke arguments use camelCase names. Use `@tauri-apps/api/core` and `@tauri-apps/plugin-dialog`. MVP operation must be functional with these commands:

| Command | Args | JSON result |
| --- | --- | --- |
| `recent_projects` | none | array of {root, name} |
| `open_project` | {root} | normalized project root string, triggers refresh |
| `close_project` | none | null, clears active project |
| `project_status` | none | {phase, current, total, message, auto_update} |
| `start_index` | none | null, starts asynchronous update |
| `cancel_index` | none | null |
| `set_auto_update` | {enabled} | null |
| `project_overview` | none | {root, name, revision, indexed_at, files, symbols, edges, unresolved, languages, modules, coverage} |
| `project_graph` | {kind, center?, depth?, limit?, query?, language?, confidence?, group?} | Graph DTO from atlas-contract; group can be directory, language, module or none |
| `project_search` | {query, limit?} | array of {node, snippet, reason} |
| `project_source` | {path, startLine?, endLine?} | {path, language, start_line, end_line, text, stale} |
| `project_context` | {query, maxTokens?} | {query, max_tokens, estimated_tokens, hits, revision, indexed_at, stale} |
| `project_changes` | {limit?} | array of {revision, indexed_at, added, modified, removed} |
| `project_metrics` | none | {latest, benchmark} |
| `install_agent_guide` | {target} | {path, updated} |

All commands that read the index can report a string error while indexing is in progress or there is no index. Poll status at a modest interval. Phase is `idle`, `scanning`, `indexing`, `ready`, `cancelled` or `error`. Index timestamps are Unix seconds. Graph types are `files`, `dependencies`, `calls`, `architecture`, `dataflow`, `api`, `impact`, `tests`. Index statistics are counts. `languages` and `coverage` map IDs to counts; `modules` is an array of module name/path strings. Context hits have {node, snippet, reason}, as search results. Node {id, name, kind, language, span, metadata?}, edge {source, target, kind, confidence, evidence, reason}, span {path, start_line, end_line}. Confidence is `explicit`, `resolved` or `inferred`.
