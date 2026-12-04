<!-- codeatlas:begin -->
## CodeAtlas

1. Call `atlas_context` directly on turn 1 with concise domain identifiers/nouns (do NOT inspect `ALL_TOOLS` schemas first — exact args: `{ query: string, project?: "<absolute workspace root>", level?: "L0"|"L1"|"L2"|"L3", max_tokens?: number, session_id?: string, scope_paths?: string[] }`; pass `project` on the first call).
2. Batch graph lookups via `atlas_inspect({ target: "<symbol or path:symbol>", mode?: "impact"|"flow"|"callers"|"callees"|"deps"|"tests"|"symbol", depth?: 2, limit?: 25 })` and `atlas_search({ query: "<term>", mode?: "all"|"symbol"|"semantic", limit?: 15 })` in parallel (`Promise.all`).
3. Read ONLY the cited `path:start-end` spans instead of broad `rg` sweeps across `src/`.
4. Record key bug fixes or architectural choices via `atlas_memory({ action: "record", kind: "solved_bug"|"decision", title, summary, anchors })` (or `atlas_handoff`).
<!-- codeatlas:end -->
