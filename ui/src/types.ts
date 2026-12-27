export type Phase = "idle" | "scanning" | "indexing" | "embedding" | "ready" | "cancelled" | "error";
export interface MemoryPreview {
  pending: boolean;
  created_at: number;
  count: number;
  new: string[];
  matching: string[];
  conflicts: { id: string; current: unknown; incoming: unknown }[];
  local_only: string[];
  invalid: string[];
  token: string;
}

export interface RecentProject {
  key: string;
  available: boolean;
  watching: boolean;
  watch_error?: string | null;
  database_bytes?: number | null;
  last?: {
    indexed_at: number;
    duration_ms: number;
    added: number;
    modified: number;
    removed: number;
  } | null;
  elapsed_ms?: number | null;
  root: string;
  name: string;
  auto_update?: boolean;
  indexed?: boolean;
  phase?: Phase;
  current?: number;
  total?: number;
  message?: string;
}
export interface RemoveResult { removed: boolean; closed_active: boolean; deleted_index: boolean }
export interface McpSnippet { binary: string; json: string; toml: string; opencode?: string }
export interface AgentClientStatus {
  id: string;
  label: string;
  config_path: string;
  detected: boolean;
  configured: boolean;
  config?: {
    state: "recognized" | "missing" | "disabled" | "conflict" | "error";
    via_path: boolean;
    resolved: string | null;
    revision: string;
  };
  updated: boolean;
  format: string;
  snippet: string;
}
export type ServerCheck = { binary: string; ms: number } & (
  | { state: "responding"; version: string; count: number }
  | { state: "timeout" }
);
export interface CliPathStatus {
  binary: string;
  install_entry: string;
  in_path: boolean;
  updated: boolean;
  hint?: string | null;
}
export interface GlobalGuideStatus {
  id: string;
  label: string;
  path: string;
  detected: boolean;
  installed: boolean;
}
export interface SetupOverview {
  binary: string;
  path: CliPathStatus;
  clients: AgentClientStatus[];
  global_guides: GlobalGuideStatus[];
}
export type Mode = "Personal" | "Shared" | "Disabled";
export interface ModeView {
  mode: Mode;
  shared: string[];
  counts: Record<string, number>;
  preview?: { token: string; diff: string; rules: string };
}

export interface Integration {
  kind: "mcp" | "path" | "global" | "project";
  target: string;
  remove: boolean;
  project?: string;
}
export interface ChangePreview {
  path: string;
  action: "add" | "remove" | "unchanged" | "review";
  diff: string;
  token: string;
  updated: boolean;
}

export interface MemoryStatus {
  mode: Mode | "Unknown";
  path: string;
  status: "outside_git" | "tracked" | "ignored" | "available" | "unavailable";
  tracked: number;
  available: number;
  decisions_ignored: boolean | null;
  warning: string | null;
}

export interface ProjectStatus { phase: Phase; current: number; total: number; message: string; auto_update: boolean }
export interface Overview {
  root: string; name: string; revision: number; indexed_at: number;
  files: number; symbols: number; edges: number; unresolved: number;
  languages: Record<string, number>; modules: string[]; coverage: Record<string, number>;
  dependency_cycles: string[][]; possibly_unreferenced_symbols: string[];
}
export interface Span { path: string; start_line: number; end_line: number }
export interface GraphNode { id: string; name: string; kind: string; language: string; span: Span; metadata?: Record<string, unknown> }
export type Confidence = "explicit" | "resolved" | "inferred";
export interface GraphEdge { source: string; target: string; kind: string; confidence: Confidence; evidence: Span; reason: string }
export interface Reference { source: string; query: string; kind: string; evidence: Span; operation?: string }
export interface GraphPath {
  from: GraphNode; to: GraphNode;
  hops: { from: GraphNode; to: GraphNode; edge_kind: string; direction: "->" | "<-";
    confidence: Confidence; evidence_path: string; evidence_line: number }[];
}
export interface GraphData { nodes: GraphNode[]; edges: GraphEdge[]; unresolved: Reference[]; truncated: boolean }
export type GraphKind = "files" | "dependencies" | "calls" | "architecture" | "dataflow" | "api" | "impact" | "tests";
export interface GraphRequest {
  kind: GraphKind; center?: string; depth?: number; limit?: number;
  query?: string; language?: string; confidence?: Confidence; group?: string;
}
export interface SearchHit { node: GraphNode; snippet: string; reason: string; evidence: Span; score?: number }
export interface SourceResult { path: string; language: string; start_line: number; end_line: number; text: string; stale: boolean }
export interface ContextResult {
  query: string; level?: string; max_tokens: number; estimated_tokens: number; acf?: string; hits: SearchHit[];
  revision: number; indexed_at: number; stale: boolean;
}
export interface ChangeEntry { revision: number; indexed_at: number; added: number; modified: number; removed: number; duration_ms: number; parsed: number; paths: Record<string, string[]>; architecture?: Record<string, string[]> }
export interface RetrievalMetrics {
  focus_or_read_hits?: number;
  read_bpe_tokens?: number | null;
  files_read: number; path_hits: number; expected_path_count?: number; estimated_context_tokens: number; milliseconds: number;
}
export interface BenchmarkCase {
  query: string; expected_path_count: number; codeatlas: RetrievalMetrics; ripgrep: RetrievalMetrics;
}
export interface BenchmarkSummary {
  atlas_path_recall: string; rg_path_recall: string;
  total_atlas_bpe_tokens: number; total_rg_bpe_tokens: number; retrieval_token_savings_pct: number | null;
}
export interface Metrics {
  latest: ChangeEntry | null;
  benchmark: { version?: string; revision?: number; generated_at?: number; case_set?: string;
    baseline?: string; tokenizer?: string; max_tokens: number; summary?: BenchmarkSummary; cases: BenchmarkCase[] } | null;
  agent_benchmark?: {
    format: string; model: string; client: string; codeatlas: string; generated_at: number;
    revision: string; suite: string; budget: number;
    runs: { task: string; arm: string; input_tokens: number | null; cached_input_tokens: number | null;
      output_tokens: number | null; mcp: number | null; shell: number | null; wall_s: number | null; success: boolean }[];
  } | null;
  estimated_full_source_tokens: number; indexed_source_bytes: number;
  semantic_enabled?: boolean; symbol_vectors?: number; memory_entries?: number;
  agent_actual_tokens: unknown;
}
export interface GuideResult { target?: string; path: string; updated: boolean }
export type MemoryLocation = { name: string; path: string; start_line: number; end_line: number };
export type MemoryDraft = {
  kind: string; title: string; summary: string; details: string; tags: string[]; anchors: string[]; refresh?: boolean;
};
export type MemoryRow = Omit<MemoryDraft, "anchors"> & {
  key: string; agent?: string; status: string; updated?: number; created?: number;
  anchors: { target: string; location?: MemoryLocation }[]; stale: string[];
};
export type MemoryView = {
  token: string; indexed: boolean; rows: MemoryRow[]; conflict: boolean; boundaries: string[]; patterns: Record<string,string>;
};
export type MemoryChange =
  | { action: "create" | "edit"; key?: string; draft: MemoryDraft }
  | { action: "archive" | "restore" | "delete"; key: string; confirmed?: boolean };
export type CleanupPreview = {
  path: string; files: string[]; token: string;
  counts: null | { decisions:number; solved:number; issues:number; conventions:number; archived:number };
};
export type CleanupResult = { removed:boolean; backup:string|null; warning:string|null };
export interface ActivityEvent {
  time: number;
  operation: string;
  client: string | null;
  project: string | null;
  duration_us: number;
  error: string | null;
}
