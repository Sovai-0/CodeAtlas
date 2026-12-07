<!-- codeatlas:begin -->
## CodeAtlas

1. Call `atlas_context` first with a few terms from the feature or symptom and any already known symbol. The default level is `L2`. Pass the absolute `project` path when the MCP server has no workspace.
2. Check `[chain]` and `[proof]` first, then Read the relevant L2 `[read]` windows you still need to inspect or edit. Stop navigating when those lines answer the task. Use one `atlas_inspect` (`flow`, `impact`, or `path` with `to`) for a missing link on known targets, or one `atlas_search` for a missing target.
3. Record key bug fixes or architectural choices via `atlas_memory({ action: "record", kind: "solved_bug"|"decision", title, summary, anchors })` (or `atlas_handoff`).
<!-- codeatlas:end -->
