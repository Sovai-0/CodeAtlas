import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import type * as T from "./types";

export const api = {
  recentProjects: () => invoke<T.RecentProject[]>("recent_projects"),
  openProject: (root: string) => invoke<string>("open_project", { root }),
  closeProject: () => invoke<void>("close_project"),
  removeProject: (root: string, deleteIndex = false) =>
    invoke<T.RemoveResult>("remove_project", { root, deleteIndex }),
  mcpConfig: () => invoke<T.McpSnippet>("mcp_config_snippet"),
  quit: () => invoke<void>("quit_app"),
  status: () => invoke<T.ProjectStatus>("project_status"),
  startIndex: () => invoke<void>("start_index"),
  cancelIndex: () => invoke<void>("cancel_index"),
  setAutoUpdate: (enabled: boolean) => invoke<void>("set_auto_update", { enabled }),
  overview: () => invoke<T.Overview>("project_overview"),
  graph: (req: T.GraphRequest) => invoke<T.GraphData>("project_graph", { ...req }),
  search: (query: string, limit = 30) => invoke<T.SearchHit[]>("project_search", { query, limit }),
  source: (path: string, startLine?: number, endLine?: number) =>
    invoke<T.SourceResult>("project_source", { path, startLine, endLine }),
  context: (query: string, maxTokens?: number) =>
    invoke<T.ContextResult>("project_context", { query, maxTokens }),
  changes: (limit = 20) => invoke<T.ChangeEntry[]>("project_changes", { limit }),
  metrics: () => invoke<T.Metrics>("project_metrics"),
  installGuide: (target: string) => invoke<T.GuideResult>("install_agent_guide", { target }),
  pickRoot: async (): Promise<string | null> => {
    const r = await open({ directory: true, multiple: false, title: "Open project folder" });
    return typeof r === "string" ? r : null;
  },
};

export const errMsg = (e: unknown): string =>
  typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
