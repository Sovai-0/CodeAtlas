import { tr, locale, changeLanguage, message } from "./i18n";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errMsg } from "./api";
import { ConnectAgentsModal } from "./ConnectAgentsModal";
import { Activity } from "./Activity";
import { ProjectPath } from "./ProjectPath";
import { VectorSetting } from "./FirstRun";
import { QueryPane, validNumber } from "./QueryPane";
import { IntegrationReview, applyChange, type Reviewed, type Task } from "./IntegrationReview";
import { MemoryBackup } from "./MemoryBackup";
import { MemoryTab } from "./MemoryTab";
import { MemoryModes } from "./MemoryModes";
import { CleanupDialog } from "./CleanupDialog";
import type * as T from "./types";

const GraphView = lazy(() => import("./GraphView"));

type Tab = "graph" | "search" | "context" | "changes" | "memory" | "metrics";
const KINDS: T.GraphKind[] = ["files", "dependencies", "calls", "architecture", "dataflow", "api", "impact", "tests"];
const TABS: Tab[] = ["graph", "search", "context", "memory", "changes", "metrics"];
type Page = "Overview" | "Repositories" | "Activity" | "Settings";
const pages = ["Overview", "Repositories", "Agents", "Activity", "Settings"] as const;
const icons = [
  "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z",
  "M3 5h7l2 3h9v12H3z", "M8 8v-5m8 5v-5M5 8h14v3a7 7 0 0 1-14 0zM12 18v4",
  "M2 12h5l3-8 4 16 3-8h5", "M3 7h4m4 0h10M3 17h10m4 0h4M7 5h4v4H7zM13 15h4v4h-4z",
];

function Connections({ connect }: { connect: () => void }) {
  const [clients, setClients] = useState<string[]>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let active = true;
    api.setupStatus().then(info => {
      if (active) setClients(info.clients.filter(c => c.configured).map(c => c.label));
    }).catch(() => { if (active) setFailed(true); });
    return () => { active = false; };
  }, []);
  return <div className="summary-line">
    <b>{tr("Configured agents")}</b>
    <span>{failed ? tr("Status unavailable") : clients ? clients.join(", ") || tr("None configured") : tr("Loading…")}</span>
    <button onClick={connect}>{tr("Connect Agents & CLI")}</button>
  </div>;
}
const date = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale);

export default function App() {
  const [page, setPage] = useState<Page>("Overview");
  const [filter, setFilter] = useState("");
  const [toolsOpen, setToolsOpen] = useState(false);
  const [lastProject, setLastProject] = useState("");
  const [language, setLanguage] = useState(locale);
  const [theme, setTheme] = useState<"light" | "dark">(() =>
    (localStorage.getItem("theme") as "light" | "dark") ??
    (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"));
  const [root, setRoot] = useState<string | null>(null);
  const [recent, setRecent] = useState<T.RecentProject[]>([]);
  const [status, setStatus] = useState<T.ProjectStatus | null>(null);
  const [overview, setOverview] = useState<T.Overview | null>(null);
  const [tab, setTab] = useState<Tab>("graph");
  const [memoryRevision, setMemoryRevision] = useState(0);
  const [error, setError] = useState<string | null>(null);
  type Inspector = { sel?: T.GraphNode; relationship?: T.GraphEdge; source?: T.SourceResult; error?: string; revision?: number };
  const [inspectors, setInspectors] = useState<Partial<Record<Tab, Inspector>>>({});
  const { sel, relationship, source, error: sourceError } = inspectors[tab] ?? {};
  const [typedPath, setTypedPath] = useState("");
  const [focus, setFocus] = useState<{ id: string; kind: T.GraphKind } | null>(null);
  const [removingRoot, setRemovingRoot] = useState<string | null>(null);
  const [removing, setRemoving] = useState(false);
  const [showConnectModal, setShowConnectModal] = useState(false);
  const [cleaning, setCleaning] = useState(false);
  const [cleanupNotice, setCleanupNotice] = useState("");
  const pendingSetup = useRef<Promise<unknown> | null>(null);
  const opening = useRef(false);

  const fail = useCallback((e: unknown) => setError(errMsg(e)), []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem("theme", theme);
  }, [theme]);

  const refreshRecents = useCallback(() => {
    api.recentProjects().then(setRecent).catch(fail);
  }, [fail]);

  useEffect(() => { refreshRecents(); }, [refreshRecents]);

  const isBusyPhase = (p?: T.Phase) => p === "scanning" || p === "indexing" || p === "embedding";
  const anyRepoBusy = useMemo(
    () => recent.some((r) => isBusyPhase(r.phase)),
    [recent],
  );
  const watchingCount = useMemo(
    () => recent.filter((r) => r.auto_update && r.phase !== "error").length,
    [recent],
  );

  // Keep multi-repository watch statuses live on the dashboard and sidebar counter.
  useEffect(() => {
    let active = true;
    const pollRecents = async () => {
      try {
        const list = await api.recentProjects();
        if (active) setRecent(list);
      } catch (e) { if (active) fail(e); }
    };
    const intervalMs = !root ? (anyRepoBusy ? 500 : 1800) : 3000;
    const t = setInterval(pollRecents, intervalMs);
    return () => { active = false; clearInterval(t); };
  }, [root, anyRepoBusy, fail]);

  const open = async (path: string, target: Tab = "graph") => {
    if (opening.current) return;
    opening.current = true;
    setRemovingRoot(null);
    setError(null);
    try {
      const project = await api.openProject(path);
      setTab(target); setToolsOpen(false);
      setLastProject(project);
      setInspectors({}); setOverview(null); setStatus(null); setFocus(null);
      setRoot(project);
      refreshRecents();
    } catch (e) { fail(e); }
    finally { opening.current = false; }
  };

  const addWatchedRepos = async (explicitPaths?: string[]) => {
    try {
      const paths = explicitPaths ?? (await api.pickRoots());
      if (paths.length === 0) return;
      setError(null);
      await api.watchProjects(paths);
      setPage("Repositories"); setFilter(""); setTypedPath("");
      refreshRecents();
    } catch (e) { fail(e); }
  };

  const toggleRepoWatch = async (targetRoot: string, enabled: boolean) => {
    try {
      await api.setAutoUpdate(enabled, targetRoot);
      refreshRecents();
      if (root && root.toLowerCase() === targetRoot.toLowerCase()) {
        setStatus(await api.status());
      }
    } catch (e) { fail(e); }
  };

  const triggerRepoIndex = async (targetRoot: string) => {
    try {
      await api.startIndex(targetRoot);
      refreshRecents();
    } catch (e) { fail(e); }
  };

  const navigate = async (next: Page) => {
    if (opening.current || removing) return;
    setPage(next); setFilter(""); setRemovingRoot(null);
    if (!root) return;
    try {
      await api.closeProject();
      setRemovingRoot(null);
      setRoot(null); setOverview(null); setStatus(null); setInspectors({}); setFocus(null);
      refreshRecents();
    }
    catch (e) { fail(e); }
  };
  const removeRepo = async (targetRoot: string) => {
    if (removing) return;
    setRemoving(true);
    setError(null);
    try {
      const res = await api.removeProject(targetRoot);
      setRemovingRoot(null);
      if (res.closed_active || root === targetRoot) {
        setRoot(null); setOverview(null); setStatus(null); setInspectors({}); setFocus(null);
      }
      setRecent(await api.recentProjects());
    } catch (e) { fail(e); }
    finally { setRemoving(false); }
  };
  const errors = recent.filter(r => r.phase === "error");
  const selected = recent.find(r => r.root === lastProject) ?? (recent.length === 1 ? recent[0] : null);
  const shown = recent.filter(r => (r.name + " " + r.root).toLowerCase().includes(filter.trim().toLowerCase()));
  const actions = (path: string) => <details className="actions" onToggle={e => {
    if (!e.currentTarget.open && removingRoot === path) setRemovingRoot(null);
  }}>
    <summary>{tr("Project actions")}</summary>
    <button disabled={removing} onClick={() => setRemovingRoot(path)}>{tr("Remove from list")}</button>
    {confirmRemoval(path)}
    {root === path && <button disabled={removing} onClick={() => {
      setRemovingRoot(null); setCleanupNotice(""); setCleaning(true);
    }}>{tr("Manage project data…")}</button>}
  </details>;

  const confirmRemoval = (path: string) => removingRoot === path && (
    <div className="confirm-box">
      <b>{tr("Remove from list?")}</b>
      <code>{path}</code>
      {tr("Watching will stop. The index, memory and settings will stay on disk.")}
      <div className="row">
        <button disabled={removing} onClick={() => void removeRepo(path)}>
          {removing ? tr("Removing…") : tr("Remove from list")}
        </button>
        <button disabled={removing} onClick={() => setRemovingRoot(null)}>{tr("Cancel")}</button>
      </div>
    </div>
  );

  // Poll status while a project is open (faster while indexing).
  const phase = status?.phase;
  useEffect(() => {
    if (!root || cleaning) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      let delay = 1600;
      try {
        const next = await api.status();
        if (!active) return;
        if (isBusyPhase(next.phase)) delay = 400;
        setStatus(next);
        if (next.phase === "ready") {
          const nextOverview = await api.overview();
          if (active && nextOverview.root === root) setOverview((current) => current?.revision === nextOverview.revision ? current : nextOverview);
        }
      } catch (e) { if (active) fail(e); }
      finally { if (active) timer = setTimeout(poll, delay); }
    };
    void poll();
    return () => { active = false; clearTimeout(timer); };
  }, [root, fail, cleaning]);

  // Each response may only update the inspector that requested this source.
  const inspect = async (item: Inspector, span?: T.Span) => {
    if (!root) return;
    const entry = { ...item, revision: overview?.revision };
    setInspectors(prev => ({ ...prev, [tab]: entry }));
    if (!span || entry.sel?.kind === "module") return;
    const finish = (patch: Inspector) => setInspectors(prev => prev[tab] === entry
      ? { ...prev, [tab]: { ...entry, ...patch } } : prev);
    try {
      const end = entry.sel?.kind === "file" ? undefined : span.end_line;
      finish({ source: await api.source(root, span.path, span.start_line, end) });
    } catch (e) { finish({ error: errMsg(e) }); }
  };
  const select = (node: T.GraphNode) => void inspect({ sel: node }, node.span);
  const selectEdge = (edge: T.GraphEdge) => {
    const { path, start_line, end_line } = edge.evidence;
    void inspect({ relationship: edge }, { path, start_line: Math.max(1, start_line - 2), end_line: end_line + 3 });
  };

  const pct = status && status.total > 0 ? Math.min(100, (status.current / status.total) * 100) : 0;
  const busy = isBusyPhase(phase);

  return (
    <div className="app">
      <aside className="side">
        <div className="brand"><span className="logo" aria-hidden="true" />CodeAtlas</div>
        <nav className="sections" aria-label={tr("Navigation")}>
          {pages.map((item, index) => <button key={item} aria-current={!root && page === item ? "page" : undefined}
            onClick={() => item === "Agents" ? setShowConnectModal(true) : void navigate(item)}>
            <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" strokeLinecap="round"><path d={icons[index]} /></svg>
            {tr(item)}
          </button>)}
        </nav>
        {root && <button className="tools-toggle" aria-expanded={toolsOpen} onClick={() => setToolsOpen(!toolsOpen)}>
          {overview?.name ?? root.split(/[\\/]/).pop()} · {tr("Project tools")}
        </button>}
        {root && (
          <section className={toolsOpen ? "tools open" : "tools"}>
            <div className="proj" title={root}><b>{overview?.name ?? root.split(/[\\/]/).pop()}</b><ProjectPath path={root} /></div>
            <div className="row">
              {busy
                ? <button onClick={() => api.cancelIndex().catch(fail)}>{tr("Cancel")}</button>
                : <button className="primary" onClick={() => api.startIndex().then(() => api.status().then(setStatus)).catch(fail)}>
                    {phase === "ready" ? tr("Update") : phase === "error" ? tr("Retry") : tr("Index")}
                  </button>}
            </div>
            {actions(root)}
            <div className={`status ${phase}`}>
              <div className="srow">{busy ? "◷" : phase === "ready" ? "✓" : phase === "error" ? "⚠" : "○"} {tr(phase ?? "")}<em>{busy ? `${status!.current}/${status!.total}` : ""}</em></div>
              {busy && <div className="bar"><i style={{ width: `${pct}%` }} /></div>}
              {status?.message && <p className="muted">{message(status.message)}</p>}
            </div>
            <label className="switch">
              <input type="checkbox" checked={status?.auto_update ?? false}
                onChange={(e) => api.setAutoUpdate(e.target.checked).then(() => { api.status().then(setStatus); refreshRecents(); }).catch(fail)} />
              {tr("Auto-update on changes")}
            </label>
            {overview && <VectorSetting key={root} project={root} busy={busy} />}
            {overview && <Stats o={overview} />}
            <ProjectMemory key={root} project={root} onError={fail} onRestore={() => {
              setInspectors({}); setMemoryRevision(n => n + 1);
            }} />
            <GuideInstaller key={"guide:"+root} project={root} onError={fail} onOpenConnect={() => setShowConnectModal(true)} />
          </section>
        )}
        <div className="grow" />
        <div className="row app-actions">
          <button className="ghost" onClick={() => setTheme(theme === "dark" ? "light" : "dark")}>
            {theme === "dark" ? tr("Light theme") : tr("Dark theme")}
          </button>
          <button className="ghost" onClick={() => api.quit().catch(fail)}>{tr("Quit")}</button>
        </div>
      </aside>

      <main className="main">
        {cleanupNotice && <div className="notice" role="status" style={{overflowWrap:"anywhere"}}>
          {cleanupNotice} <button onClick={()=>setCleanupNotice("")}>{tr("Dismiss")}</button></div>}
        {error && <div className="error" role="alert">{error}<button onClick={() => setError(null)} aria-label={tr("Dismiss")}>×</button></div>}
        {!root ? (
          <div className="scroll pad home" key={page}>
            <h2>{tr(page)}</h2>
            {page === "Settings" ? <section className="summary-line">
              <label>Language / Язык <select value={language} onChange={e => setLanguage(changeLanguage(e.target.value))}>
                <option value="en">English</option><option value="ru">Русский</option>
              </select></label>
            </section> : page === "Activity" ? <Activity diagnose={async project => {
              if (project && recent.some(r => r.root === project)) await open(project);
              setShowConnectModal(true);
            }} /> : recent.length === 0 ? (
              <div className="empty">
                <h2>{tr("Find the code behind a question")}</h2>
                <p>{tr("Choose a folder to build a local index. Open its graph, then use Agents to check the server.")}</p>
                <button className="primary" onClick={() => void addWatchedRepos()}>{tr("+ Add repositories…")}</button>
                <form className="project-path" onSubmit={event => {
                  event.preventDefault();
                  if (typedPath.trim()) void addWatchedRepos([typedPath.trim()]);
                }}>
                  <input aria-label={tr("Project folder path")} placeholder={tr("Or paste a repo path to watch")} value={typedPath}
                    onChange={event => setTypedPath(event.target.value)} />
                  <button type="submit" disabled={!typedPath.trim()} aria-label={tr("Add path")}>+</button>
                </form>
              </div>
            ) : page === "Overview" ? <>
              {errors.map(r => <div key={r.root} className="error summary-line">
                <b>⚠ {r.name}</b><span>{message(r.message || "Index failed")}</span>
                <button onClick={() => void triggerRepoIndex(r.root)}>{tr("Retry")}</button>
              </div>)}
              <section className="summary-line">
                {selected ? <div><b>{selected.name}</b><ProjectPath key={selected.root} path={selected.root} /></div> :
                  <span>{tr("Choose a repository to explore its graph or open its memory.")}</span>}
                {selected && <button onClick={() => void open(selected.root, "memory")}>{tr("Memory")} · {selected.name}</button>}
                <button className="primary" onClick={() => navigate("Repositories")}>{tr("View repositories")}</button>
              </section>
              <Connections key={String(showConnectModal)} connect={() => setShowConnectModal(true)} />
              <Activity compact diagnose={() => navigate("Activity")} />
            </> : (
            <div>
              <div className="dash-actions">
                <input type="search" placeholder={tr("Find repository…")} aria-label={tr("Find repository")} value={filter} onChange={e => setFilter(e.target.value)} />
                <button onClick={() => api.updateAllProjects().then(() => refreshRecents()).catch(fail)}>{tr("Update all")}</button>
                <button className="primary" onClick={() => void addWatchedRepos()}>{tr("+ Add repositories…")}</button>
              </div>
              <p className="counts">
                <span>{tr("Total ·")} {recent.length}</span><span>{tr("Watching ·")} {watchingCount}</span>
                <span>{tr("Paused ·")} {recent.length - watchingCount - errors.length}</span><span>{tr("Errors ·")} {errors.length}</span>
              </p>
              {!shown.length && <p>{tr("No repositories match.")}</p>}
              <div className="repo-grid">
                {shown.map((r) => {
                  const rBusy = isBusyPhase(r.phase);
                  const rPct = r.total && r.total > 0 ? Math.min(100, ((r.current ?? 0) / r.total) * 100) : 0;
                  const dotClass = rBusy ? "busy" : r.phase === "error" ? "err" : (r.auto_update && r.indexed) ? "ok" : "off";
                  const badgeText = rBusy
                    ? `${tr(r.phase ?? "")}${r.total ? ` ${r.current ?? 0}/${r.total}` : ""}`
                    : r.phase === "error"
                      ? "error"
                      : r.auto_update && r.indexed
                        ? "watching · ready"
                        : r.indexed
                          ? "paused · indexed"
                          : "not indexed";
                  return (
                    <div className="repo-card" key={r.root}>
                      <div className="repo-card-top">
                        <div className="repo-card-title"><b title={r.name}>{r.name}</b></div>
                        <span className={`repo-badge ${dotClass}`}>{rBusy ? "◷" : dotClass === "err" ? "⚠" : dotClass === "ok" ? "✓" : "Ⅱ"} {tr(badgeText)}</span>
                      </div>
                      <ProjectPath path={r.root} />
                      {rBusy && <div className="bar"><i style={{ width: `${rPct}%` }} /></div>}
                      {r.elapsed_ms != null && <small>{rBusy ? tr("Elapsed") : tr("Last run")} · {(r.elapsed_ms / 1000).toFixed(1)} {tr("s")}</small>}
                      {r.message && <p className={r.phase === "error" ? "error" : "muted repo-msg"}>{message(r.message)}</p>}
                      <div className="repo-card-foot">
                        <label className="repo-watch-toggle">
                          <input type="checkbox" checked={Boolean(r.auto_update)}
                            onChange={(e) => void toggleRepoWatch(r.root, e.target.checked)} />
                          {tr("Auto-watch")}
                        </label>
                        <div className="repo-card-btns">
                          {rBusy ? (
                            <button onClick={() => api.cancelIndex(r.root).then(refreshRecents).catch(fail)}>{tr("Cancel")}</button>
                          ) : (
                            <button onClick={() => void triggerRepoIndex(r.root)}>{r.phase === "error" ? tr("Retry") : r.indexed ? tr("Update") : tr("Index")}</button>
                          )}
                          <button onClick={() => void open(r.root, "memory")}>{tr("Memory")}</button>
                          <button className="primary" onClick={() => void open(r.root)}>{tr("Open graph")}</button>
                        </div>
                      </div>
                      {actions(r.root)}
                    </div>
                  );
                })}
              </div>
            </div>
          )}
          </div>
        ) : (
          <>
            <nav className="tabs">{TABS.map((t) => <button key={t} className={t === tab ? "on" : ""} onClick={() => setTab(t)}>{tr(t)}</button>)}</nav>
            {phase !== "ready" && !busy && !overview && <div className="notice">{tr("Index the project to explore its graph.")}</div>}
            <div className="content">
              <div className="panel">
                <GraphTab key={JSON.stringify([root, memoryRevision])} root={root} visible={tab === "graph"} overview={overview} dark={theme === "dark"} focus={focus}
                  selected={sel?.id} onSelect={select} onEdge={selectEdge} />
                {(["search", "context"] as const).map(mode => (
                  <QueryPane key={JSON.stringify([root, memoryRevision, mode])} mode={mode} root={root}
                    active={tab === mode} revision={overview?.revision} selected={inspectors[mode]?.sel?.id} onPick={select} />
                ))}
                {tab === "changes" && <ChangesTab key={overview?.revision} onError={fail} />}
                {tab === "metrics" && <MetricsTab key={overview?.revision} onError={fail} />}
                {tab === "memory" && root && <MemoryTab key={root+memoryRevision} project={root} revision={overview?.revision} restored={memoryRevision}
                  onSource={span => inspect({}, span)} />}
              </div>
              {(sel || relationship || source || sourceError) && (
                <aside className="detail">
                  <button className="x" onClick={() => setInspectors(prev => ({ ...prev, [tab]: undefined }))} aria-label={tr("Close inspector")}>×</button>
                  {sourceError && <p role="alert">{sourceError}</p>}
                  {sel && <><h3>{sel.name}</h3>
                    <p className="muted">{sel.kind} · {sel.language}<br />{sel.span.path}:{sel.span.start_line}-{sel.span.end_line}</p>
                    <div className="row">
                      {(["calls", "impact", "tests"] as const).map((kind) => <button key={kind} onClick={() => {
                        setFocus({ id: sel.id, kind });
                        setTab("graph");
                      }}>{tr(kind)}</button>)}
                    </div></>}
                  {relationship && <><h3>{relationship.kind}</h3><p>{relationship.reason}</p>
                    <p className="muted">{relationship.confidence} · {relationship.evidence.path}:{relationship.evidence.start_line}</p></>}
                  {source && overview && inspectors[tab]?.revision !== overview.revision
                    ? <div className="notice">{tr("Index changed. Select the symbol again to reload the source.")}</div>
                    : source?.stale && <div className="notice">{tr("Source changed since last index.")}</div>}
                  {source && <pre className="code"><code>{source.text.split("\n").map((l, i) =>
                    <span className="code-line" key={i}><span className="ln">{source.start_line + i}</span>{highlight(l, source.language)}</span>)}</code></pre>}
                </aside>
              )}
            </div>
          </>
        )}
      </main>
      {root && cleaning && <CleanupDialog project={root} close={result=>{
        setCleaning(false);
        if (!result) return;
        setOverview(null); setStatus(null); setInspectors({}); setFocus(null);
        setError(null); setTab("graph"); setMemoryRevision(n=>n+1);
        if (result.removed) setRoot(null);
        setCleanupNotice([result.backup ? tr("Data deleted. Memory backup · ")+result.backup : tr("Index cleared."),
          result.removed ? tr("Removed from list.") : tr("Select Index to rebuild."), result.warning].filter(Boolean).join(" "));
        refreshRecents();
      }}/>}
      {showConnectModal && (
        <ConnectAgentsModal key={root} root={root} indexed={phase === "ready" && overview?.root === root} onClose={() => setShowConnectModal(false)} pending={pendingSetup} />
      )}
    </div>
  );
}

function Stats({ o }: { o: T.Overview }) {
  const langs = Object.entries(o.languages).sort((a, b) => b[1] - a[1]);
  const total = langs.reduce((s, [, n]) => s + n, 0) || 1;
  return (
    <div className="stats">
      <div className="grid">
        {([[tr("Files"), o.files], [tr("Symbols"), o.symbols], [tr("Edges"), o.edges], [tr("Unresolved"), o.unresolved]] as const)
          .map(([k, v]) => <div key={k}><b>{v.toLocaleString(locale)}</b><span>{k}</span></div>)}
      </div>
      <p className="muted">{tr("rev")} {o.revision} · {date(o.indexed_at)}</p>
      <h4>{tr("Languages")}</h4>
      {langs.map(([l, n]) => (
        <div className="lang" key={l}><span>{l}</span><div className="bar"><i style={{ width: `${(n / total) * 100}%` }} /></div><em>{n}</em></div>
      ))}
      {Object.keys(o.coverage).length > 0 && <>
        <h4>{tr("Coverage")}</h4>
        {Object.entries(o.coverage).map(([k, v]) => <div className="lang" key={k}><span>{k}</span><em>{v} {tr("relations")}</em></div>)}
      </>}
      {!!o.dependency_cycles?.length && <details className="finding">
        <summary>{o.dependency_cycles.length} {tr("import cycles")}</summary>
        <ul>{o.dependency_cycles.map((files) => <li key={files.join("/")}>{files.join(", ")}</li>)}</ul>
      </details>}
      {!!o.possibly_unreferenced_symbols?.length && <details className="finding">
        <summary>{o.possibly_unreferenced_symbols.length} {tr("possibly unreferenced")}</summary>
        <ul>{o.possibly_unreferenced_symbols.map((name) => <li key={name}>{name.replace(/^symbol:/, "")}</li>)}</ul>
      </details>}
    </div>
  );
}

function ProjectMemory({ project, onError, onRestore }: { project: string; onError: (e: unknown) => void; onRestore: () => void }) {
  const [status, setStatus] = useState<T.MemoryStatus>();
  const [preview, setPreview] = useState<Awaited<ReturnType<typeof api.projectIgnore>>>();
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let active = true;
    api.memoryStatus().then(s => { if (active) setStatus(s); })
      .catch(e => { if (active) onError(e); });
    return () => { active = false; };
  }, [refresh, onError]);

  const changeIgnore = async (token?: string) => {
    setBusy(true);
    try {
      const next = await api.projectIgnore(token);
      setPreview(token ? undefined : next);
      if (token) setRefresh(v => v + 1);
    } catch (e) { setPreview(undefined); onError(e); }
    finally { setBusy(false); }
  };

  const labels = {
    outside_git: tr("Outside Git"), tracked: tr("Tracked by Git"), ignored: tr("Ignored by Git"),
    available: tr("Available to add"), unavailable: tr("Git unavailable"),
  };
  return (
    <details className="memory-info">
      <summary>{tr("Project memory ·")} {status ? [tr(status.mode), labels[status.status]].filter(Boolean).join(" · ") : tr("Checking Git…")}</summary>
      <MemoryModes project={project} onChange={() => {
        setPreview(undefined); setRefresh(v => v + 1); onRestore();
      }} />
      {status && <>
        <code>{status.path}</code>
        <p>{tr("New projects use local memory by default. Rebuilding the index cannot restore it.")}</p>
        {status.decisions_ignored !== null && <p>
          {tr("Tracked files:")} {status.tracked} {tr("· Available to add:")} {status.available}.
          {status.decisions_ignored === false && tr(" Decisions may be added to Git.")}
          {status.tracked > 0 && tr(" Ignore rules do not untrack existing files.")}
        </p>}
        {status.warning && <p role="alert">{message(status.warning)}</p>}
        <button onClick={() => api.openMemoryFolder().catch(onError)}>{tr("Open memory folder")}</button>
        <button onClick={() => setRefresh(v => v + 1)}>{tr("Check Git again")}</button>
      </>}
      <MemoryBackup disabled={status?.mode==="Disabled"} onRestore={() => { setRefresh(v => v + 1); onRestore(); }} />
      {status?.mode !== "Shared" && <>
      <p>{tr("Some build tools only read the project .gitignore. Adding a rule changes this file for everyone who receives it.")}</p>
      {!preview ? <button disabled={busy} onClick={() => void changeIgnore()}>{tr("Preview .gitignore")}</button> :
        <div className="guide-confirm">
          <code>{preview.path}</code>
          <code>{preview.diff || tr("Rule already present")}</code>
          {preview.diff && <button disabled={busy} onClick={() => void changeIgnore(preview.token)}>{tr("Apply rule")}</button>}
          <button disabled={busy} onClick={() => setPreview(undefined)}>{tr("Cancel")}</button>
        </div>}
      </>}
    </details>
  );
}

function GuideInstaller({ project, onError, onOpenConnect }: { project: string; onError: (e: unknown) => void; onOpenConnect: () => void }) {
  const [target, setTarget] = useState("agents");
  const [review, setReview] = useState<Task[]>();
  const [busy, setBusy] = useState(false);
  const [res, setRes] = useState("");
  function show(remove: boolean) {
    setRes("");
    setReview([{kind:"project", project, label:tr("Project guide"), target, remove}]);
  }
  async function apply([task]: Reviewed[]) {
    setReview(undefined); setBusy(true);
    try { setRes(await applyChange(task)); }
    catch (e) { onError(e); }
    finally { setBusy(false); }
  }
  return <div className="guide">
    <h4>{tr("Project instructions")}</h4>
    <select disabled={busy || !!review} aria-label={tr("Instruction file")} value={target} onChange={e => { setTarget(e.target.value); setRes(""); }}>
      <option value="agents">AGENTS.md</option>
      <option value="claude">CLAUDE.md</option>
      <option value="gemini">GEMINI.md</option>
    </select>
    <div className="row">
      <button disabled={busy || !!review} onClick={() => show(false)}>{tr("Add guide block")}</button>
      <button disabled={busy || !!review} onClick={() => show(true)}>{tr("Remove block")}</button>
    </div>
    {review && <IntegrationReview tasks={review} onCancel={() => setReview(undefined)} onApply={apply} />}
    {res && <p role="status">{res}</p>}
    <button disabled={busy} onClick={onOpenConnect}>{tr("Connect MCP")}</button>
    <p className="muted">{tr("Global guides are available in Connect MCP.")}</p>
  </div>;
}

function GraphTab({ root, visible, overview, dark, focus, selected, onSelect, onEdge }: {
  root: string; visible: boolean; overview: T.Overview | null; dark: boolean; selected?: string;
  focus: { id: string; kind: T.GraphKind } | null;
  onSelect: (n: T.GraphNode) => void; onEdge: (e: T.GraphEdge) => void;
}) {
  const [req, setReq] = useState<T.GraphRequest>({
    kind: focus?.kind ?? "architecture", center: focus?.id,
  });
  const [filter, setFilter] = useState("");
  const [depth, setDepth] = useState("1");
  const [limit, setLimit] = useState("180");
  const valid = validNumber(depth, 1, 4, 1) && validNumber(limit, 10, 500, 10);
  const [failure, setFailure] = useState("");
  const last = useRef<{ key: string }>();
  const [data, setData] = useState<T.GraphData | null>(null);
  const [loading, setLoading] = useState(false);
  const langs = useMemo(() => Object.keys(overview?.languages ?? {}), [overview]);
  const set = (p: Partial<T.GraphRequest>) => setReq((r) => ({ ...r, ...p }));
  useEffect(() => {
    if (focus) setReq((current) => ({ ...current, kind: focus.kind, center: focus.id, query: undefined }));
  }, [focus]);

  useEffect(() => {
    if (!visible || !overview || !valid) return;
    const options = { ...req, depth: Number(depth), limit: Number(limit) };
    const key = JSON.stringify([root, overview.revision, options]);
    if (key === last.current?.key) return;
    const timer = setTimeout(() => {
      const request = { key };
      last.current = request;
      setLoading(true);
      setFailure("");
      api.graph(root, options).then(graph => {
        if (last.current === request) setData(graph);
      }).catch(e => {
        if (last.current === request) { setFailure(errMsg(e)); last.current = undefined; setLoading(false); }
      }).finally(() => { if (last.current === request) setLoading(false); });
    }, last.current ? 180 : 0);
    return () => clearTimeout(timer);
  }, [visible, root, overview, req, valid, depth, limit]);

  if (!visible) return null;
  return (
    <div className="graphtab">
      <div className="toolbar">
        <select aria-label={tr("Graph view")} value={req.kind} onChange={(e) => set({ kind: e.target.value as T.GraphKind })}>
          {KINDS.map((k) => <option key={k} value={k}>{tr(k)}</option>)}
        </select>
        <select aria-label={tr("Language")} value={req.language ?? ""} onChange={(e) => set({ language: e.target.value || undefined })}>
          <option value="">{tr("all languages")}</option>{langs.map((l) => <option key={l}>{l}</option>)}
        </select>
        <select aria-label={tr("Evidence level")} value={req.confidence ?? ""} onChange={(e) => set({ confidence: (e.target.value || undefined) as T.Confidence | undefined })}>
          <option value="">{tr("Any confidence")}</option><option value="explicit">{tr("Explicit")}</option>
          <option value="resolved">{tr("Resolved")}</option><option value="inferred">{tr("Inferred")}</option>
        </select>
        <select aria-label={tr("Group nodes")} value={req.group ?? ""} onChange={(e) => set({ group: e.target.value || undefined })}>
          <option value="">{tr("No groups")}</option><option value="module">{tr("By module")}</option>
          <option value="directory">{tr("By directory")}</option><option value="language">{tr("By language")}</option>
        </select>
        <label>{tr("Depth")} <input type="number" required min={1} max={4} value={depth} onChange={e => setDepth(e.target.value)} /></label>
        <label>{tr("Limit")} <input type="number" required min={10} max={500} step={10} value={limit} onChange={e => setLimit(e.target.value)} /></label>
        <input className="grow" aria-label={tr("Graph search")} placeholder={tr("Find in graph…")} value={filter}
          onChange={(e) => setFilter(e.target.value)}
          onKeyDown={(e) => valid && e.key === "Enter" && set({ query: filter.trim() || undefined, center: undefined })} />
        {req.center && <button onClick={() => set({ center: undefined })}>{tr("Clear focus")}</button>}
      </div>
      {!valid && <div className="notice">{tr("Depth must be 1–4. Limit must be 10–500 in steps of 10.")}</div>}
      {failure && <div role="alert" className="error">{failure}<button disabled={!valid} onClick={() => set({})}>{tr("Retry")}</button></div>}
      <div className="graphwrap">
        {loading && <div className="overlay">{tr("Loading…")}</div>}
        {data && data.nodes.length === 0 && !loading && <div className="overlay">{tr("No nodes for this view.")}</div>}
        <Suspense fallback={<div className="overlay">{tr("Loading graph…")}</div>}>
          <GraphView data={data} selected={selected} dark={dark} onSelect={onSelect} onExpand={(n) => set({ center: n.id })} onEdge={onEdge} />
        </Suspense>
        {data && <div className="legend">
          {data.nodes.length} {tr("nodes ·")} {data.edges.length} {tr("edges")}
          {data.unresolved.length > 0 && <details>
            <summary>{data.unresolved.length} {tr("unresolved")}</summary>
            <ul>{data.unresolved.slice(0, 15).map((entry, index) => <li key={index}>
              {entry.query} · {entry.evidence.path}:{entry.evidence.start_line}
            </li>)}</ul>
          </details>}
          {data.truncated && <b> {tr("· truncated")}</b>}
          <span className="muted"> {tr("— click: source, double-click: focus")}</span>
        </div>}
      </div>
    </div>
  );
}

function ChangesTab({ onError }: { onError: (e: unknown) => void }) {
  const [rows, setRows] = useState<T.ChangeEntry[] | null>(null);
  useEffect(() => { api.changes(50).then(setRows).catch(onError); }, [onError]);
  if (!rows) return <p className="muted pad">{tr("Loading…")}</p>;
  if (!rows.length) return <p className="muted pad">{tr("No recorded changes.")}</p>;
  return (
    <div className="scroll"><table className="tbl"><thead><tr><th>{tr("Revision")}</th><th>{tr("Indexed")}</th><th>{tr("Added")}</th><th>{tr("Modified")}</th><th>{tr("Removed")}</th></tr></thead>
      <tbody>{rows.map((r) => <tr key={r.revision}><td><details>
        <summary>{r.revision}</summary>
        {Object.entries(r.paths).map(([action, paths]) => <div key={action}><b>{action}</b><ul>{paths.map((path) => <li key={path}>{path}</li>)}</ul></div>)}
        {Object.entries(r.architecture ?? {}).map(([action, edges]) => <div key={"architecture:" + action}>
          <b>{tr("Architecture ·")} {action}</b><ul>{edges.map((edge) => <li key={edge}>{edge}</li>)}</ul>
        </div>)}
      </details></td><td>{date(r.indexed_at)}</td>
        <td className="add">+{r.added}</td><td className="mod">~{r.modified}</td><td className="rem">−{r.removed}</td></tr>)}</tbody></table></div>
  );
}

function MetricsTab({ onError }: { onError: (e: unknown) => void }) {
  const [m, setM] = useState<T.Metrics | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    api.metrics().then(result => { if (active) setM(result); }).catch(e => {
      if (active) { setError(errMsg(e)); onError(e); }
    });
    return () => { active = false; };
  }, [onError]);
  if (error) return <p role="alert" className="pad">{error}</p>;
  if (!m) return <p className="muted pad">{tr("Loading…")}</p>;
  const report = m.benchmark;
  const sum = report?.summary;
  const live = m.agent_benchmark;
  const count = (n?: number | null) => n == null ? tr("No data") : n.toLocaleString(locale);
  const delta = (base: number, actual: number) => {
    if (!Number.isFinite(base) || !Number.isFinite(actual)) return <span>{tr("No data")}</span>;
    const diff = base - actual;
    const pct = base > 0 ? (Math.abs(diff) * 100 / base).toFixed(1) + "%" : tr("N/A");
    return <span className={diff > 0 ? "add" : diff < 0 ? "rem" : ""}>
      {diff === 0 ? tr("No change") : diff > 0 ? tr("Saved") : tr("Extra spent")} · {count(Math.abs(diff))} BPE ({pct})
    </span>;
  };
  return (
    <div className="scroll pad">
      <div className="metric-grid">
        <div><small>{tr("Full source estimate · bytes / 4")}</small><strong>{count(m.estimated_full_source_tokens)}</strong></div>
        <div><small>{tr("Last index duration")}</small><strong>{m.latest ? count(m.latest.duration_ms) + " ms" : tr("No data")}</strong></div>
        <div><small>{tr("Semantic ONNX vectors")}</small><strong>{m.semantic_enabled ? count(m.symbol_vectors) : tr("Disabled")}</strong></div>
        <div><small>{tr("Project memory items")}</small><strong>{count(m.memory_entries)}</strong></div>
      </div>
      <h4>{tr("Retrieval · L2 context")}</h4>
      {report && sum && Array.isArray(report.cases) ? <>
        <p className="muted">benchmark.json · CodeAtlas {report.version ?? tr("unknown version")} · {report.generated_at ? date(report.generated_at) : tr("date unavailable")} ·
          {" "}{tr("revision")} {report.revision ?? "—"} · {report.cases.length} {tr("tasks · set")} {report.case_set?.slice(0, 12) ?? "unknown"} {tr("· budget")} {count(report.max_tokens)} · {report.tokenizer}</p>
        {m.latest && report.revision != null && report.revision !== m.latest.revision && <p className="mod">{tr("This report covers an earlier index revision.")}</p>}
        <div className="metric-grid">
          <div><small>{tr("ACF · focus paths")}</small><strong>{count(sum.total_atlas_bpe_tokens)} BPE · {sum.atlas_path_recall}</strong></div>
          <div><small>{report.baseline ?? tr("Baseline")} {tr("· excerpts")}</small><strong>{count(sum.total_rg_bpe_tokens)} BPE · {sum.rg_path_recall}</strong></div>
          <div><small>{tr("Difference from baseline")}</small><strong>{delta(sum.total_rg_bpe_tokens, sum.total_atlas_bpe_tokens)}</strong></div>
        </div>
        <p className="muted">{tr("Read BPE estimates the suggested source lines with overlaps removed. Session usage is measured separately.")}</p>
        <table className="tbl"><thead><tr><th>{tr("Task")}</th><th>{tr("Focus / with reads / baseline")}</th><th>{tr("ACF / baseline")}</th><th>{tr("Read BPE")}</th><th>{tr("Difference")}</th></tr></thead>
          <tbody>{report.cases.map(({query, codeatlas: a, ripgrep: b, expected_path_count: n}, i) =>
            <tr key={i}><td>{query}<br /><small>{Math.round(a.milliseconds)} {tr("ms /")} {Math.round(b.milliseconds)} {tr("ms")}</small></td>
              <td>{a.path_hits}/{n} · {a.focus_or_read_hits == null ? "—" : a.focus_or_read_hits + "/" + n} · {b.path_hits}/{n}</td>
              <td>{count(a.estimated_context_tokens)} / {count(b.estimated_context_tokens)}</td><td>{count(a.read_bpe_tokens)}</td>
              <td>{delta(b.estimated_context_tokens, a.estimated_context_tokens)}</td></tr>)}</tbody></table>
      </> : <p>{tr("No retrieval data. Save a JSON array such as")} <code>{'[{"query":"entry point","expected_paths":["src/main.rs"]}]'}</code> in cases.json,
        or choose an existing file with <code>codeatlas benchmark --cases cases.json --max-tokens 1500</code> {tr("in this project. Reopen Metrics after running.")}</p>}
      <h4>{tr("Codex sessions · actual usage")}</h4>
      {live?.format === "paired-v1" && Array.isArray(live.runs) ? <>
        <p className="muted">agent_benchmark.json · {live.model} · {live.client} · {live.codeatlas} · {date(live.generated_at)} · {live.revision.slice(0, 10)} ·
          {" "}{tr("set")} {live.suite.slice(0, 12)} {tr("· requested budget")} {live.budget}{tr(". Cached tokens are included in input.")}</p>
        <table className="tbl"><thead><tr><th>{tr("Task / arm")}</th><th>{tr("Input")}</th><th>{tr("Cached")}</th><th>{tr("Output")}</th><th>{tr("MCP / shell")}</th><th>{tr("Seconds")}</th><th>{tr("Check")}</th></tr></thead>
          <tbody>{live.runs.map((r,i) => <tr key={i}><td>{r.task} · {r.arm}</td><td>{count(r.input_tokens)}</td>
            <td>{count(r.cached_input_tokens)}</td><td>{count(r.output_tokens)}</td><td>{count(r.mcp)} / {count(r.shell)}</td>
            <td>{count(r.wall_s)}</td><td>{r.success ? tr("Pass") : tr("Fail")}</td></tr>)}</tbody></table>
      </> : <p className="muted">{tr("No paired session data. Load a paired-v1 report as .codeatlas/metrics/agent_benchmark.json. Live runs consume Codex quota.")}</p>}
    </div>
  );
}

function highlight(line: string, language: string) {
  if (["markdown", "text", "plaintext"].includes(language.toLowerCase())) return line;
  const parts = line.split(/(\/\/.*|# .+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\b(?:import|export|from|def|fn|func|function|class|struct|enum|interface|impl|pub|let|const|var|val|return|if|elif|else|match|switch|async|await|new|use|using|package|type|for|while|in|yield|null|None|true|false|SELECT|FROM|WHERE|CREATE|ALTER|TABLE)\b|\b\d+(?:\.\d+)?\b)/g);
  return parts.map((part, index) => {
    if (index % 2 === 0) return part;
    const kind = /^(\/\/|# )/.test(part) ? "comment" : /^["']/.test(part) ? "string" : /^\d/.test(part) ? "number" : "keyword";
    return <span key={index} className={"syntax-" + kind}>{part}</span>;
  });
}
