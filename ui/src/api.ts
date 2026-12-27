import { locale, tr } from "./i18n";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import type * as T from "./types";

export const api = {
  trayLanguage: (russian: boolean) => invoke<void>("tray_language", { russian }),
  activity: (action: "read" | "enable" | "disable" | "clear") =>
    invoke<{enabled: boolean; events: T.ActivityEvent[]}>("local_activity", { action }),
  recentProjects: () => invoke<T.RecentProject[]>("recent_projects"),
  openProject: (root: string) => invoke<string>("open_project", { root }),
  watchProjects: (roots: string[]) =>
    invoke<{limit: number; skipped: {root: string; reason: string}[]}>("watch_projects", { roots }),
  closeProject: () => invoke<void>("close_project"),
  removeProject: (root: string) => invoke<T.RemoveResult>("remove_project", { root }),
  previewCleanup: (project: string, full: boolean) => invoke<T.CleanupPreview>("preview_cleanup", { project, full }),
  applyCleanup: (request: {project:string; full:boolean; token:string; folder:string|null; forget:boolean; confirmation:string}) =>
    invoke<T.CleanupResult>("apply_cleanup", { request }),
  mcpConfig: () => invoke<T.McpSnippet>("mcp_config_snippet"),
  setupStatus: () => invoke<T.SetupOverview>("agent_setup_status"),
  clientConfig: (client: string) =>
    invoke<NonNullable<T.AgentClientStatus["config"]>>("agent_setup_status", { client }),
  checkServer: (client: string, revision: string) =>
    invoke<T.ServerCheck>("check_mcp_server", { client, revision }),
  integration: (task: T.Integration, apply?: string) =>
    invoke<T.ChangePreview>("integration_change", { ...task, apply }),
  quit: () => invoke<void>("quit_app"),
  status: () => invoke<T.ProjectStatus>("project_status"),
  vectors: (project: string, enabled?: boolean) =>
    invoke<{stable: boolean; semantic: boolean}>("symbol_vector_mode", { project, enabled }),
  startIndex: (root?: string, wait = false) => invoke<void>("start_index", { root, wait }),
  cancelIndex: (root?: string) => invoke<void>("cancel_index", { root }),
  setAutoUpdate: (enabled: boolean, root?: string, wait = false) =>
    invoke<void>("set_auto_update", { enabled, root, wait }),
  overview: () => invoke<T.Overview>("project_overview"),
  memoryStatus: () => invoke<T.MemoryStatus>("memory_status"),
  memoryMode: (project: string, target?: T.Mode, files: string[] = [], apply?: string) =>
    invoke<T.ModeView>("memory_mode", { project, target, files, apply }),
  projectMemory: (project: string, edit?: [string, T.MemoryChange]) =>
    invoke<T.MemoryView>("project_memory", { project, edit: edit ?? null }),
  backupFolder: () => open({ directory: true, multiple: false, title: tr("Choose a private backup folder outside the project") }),
  backupFile: () => open({ multiple: false, title: tr("Preview memory backup"), filters: [{ name: tr("CodeAtlas memory"), extensions: ["json"] }] }),
  exportMemory: (folder: string) => invoke<{ path: string; count: number }>("export_memory", { folder }),
  previewMemory: (file: string) => invoke<T.MemoryPreview>("preview_memory", { file }),
  restoreMemory: (file: string, folder: string, token: string, replace: string[], exact: boolean) =>
    invoke<{ changed: boolean; indexed: boolean; safety?: string; count?: number; warning?: string }>(
      "restore_memory", { file, folder, choices: { token, replace, exact } }),
  openMemoryFolder: () => invoke<void>("open_memory_folder"),
  projectIgnore: (apply?: string) =>
    invoke<{ path: string; diff: string; token: string }>("project_ignore", { apply }),
  graph: (project: string, req: T.GraphRequest) => invoke<T.GraphData>("project_graph", { project, ...req }),
  graphPath: (project: string, from: string, to: string) =>
    invoke<[number, T.GraphPath | null]>("graph_path", { project, from, to }),
  openLocation: (project: string, id: string, editor: string) => invoke<void>("open_graph_location", { project, id, editor }),
  saveGraph: (bytes: Uint8Array) => invoke<string | null>("save_graph_png", bytes),
  search: (project: string, query: string, limit = 30, exact = false) => invoke<T.SearchHit[]>("project_search", { project, query, limit, exact }),
  source: (project: string, path: string, startLine?: number, endLine?: number) =>
    invoke<T.SourceResult>("project_source", { project, path, startLine, endLine }),
  context: (project: string, query: string, maxTokens: number) =>
    invoke<T.ContextResult>("project_context", { project, query, maxTokens }),
  changes: (limit = 20) => invoke<T.ChangeEntry[]>("project_changes", { limit }),
  metrics: () => invoke<T.Metrics>("project_metrics"),
  pickRoots: async (): Promise<string[]> => {
    const r = await open({ directory: true, multiple: true, title: tr("Select one or more repository folders") });
    if (Array.isArray(r)) return r.filter((item): item is string => typeof item === "string");
    return typeof r === "string" ? [r] : [];
  },
};

export const errMsg = (e: unknown): string => {
  const raw = typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e) ?? String(e);
  const label = tr(raw);
  return locale === "ru" && label === raw && !/[а-яё]/i.test(raw) ? tr("Operation failed") + " · " + raw : label;
};
