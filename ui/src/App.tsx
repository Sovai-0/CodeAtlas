import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errMsg } from "./api";
import { ConnectAgentsModal } from "./ConnectAgentsModal";
import { MemoryBackup } from "./MemoryBackup";
import { MemoryTab } from "./MemoryTab";
import { MemoryModes } from "./MemoryModes";
import { CleanupDialog } from "./CleanupDialog";
import type * as T from "./types";

const GraphView = lazy(() => import("./GraphView"));

type Tab = "graph" | "search" | "context" | "changes" | "memory" | "metrics";
const KINDS: T.GraphKind[] = ["files", "dependencies", "calls", "architecture", "dataflow", "api", "impact", "tests"];
const TABS: Tab[] = ["graph", "search", "context", "changes", "memory", "metrics"];
const date = (seconds: number) => new Date(seconds * 1000).toLocaleString();

export default function App() {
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
  const [sel, setSel] = useState<T.GraphNode | null>(null);
  const [source, setSource] = useState<T.SourceResult | null>(null);
  const [relationship, setRelationship] = useState<T.GraphEdge | null>(null);
  const [typedPath, setTypedPath] = useState("");
  const [focus, setFocus] = useState<{ id: string; kind: T.GraphKind } | null>(null);
  const [removingRoot, setRemovingRoot] = useState<string | null>(null);
  const [removing, setRemoving] = useState(false);
  const [showConnectModal, setShowConnectModal] = useState(false);
  const [cleaning, setCleaning] = useState(false);
  const [cleanupNotice, setCleanupNotice] = useState("");
  const pendingSetup = useRef<Promise<unknown> | null>(null);
  const selection = useRef(0);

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
    () => recent.filter((r) => r.auto_update && (r.indexed || isBusyPhase(r.phase) || r.phase === "ready")).length,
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

  const open = async (r?: string | null) => {
    setRemovingRoot(null);
    try {
      if (r) {
        selection.current += 1;
        setError(null); setSel(null); setRelationship(null); setSource(null); setOverview(null); setFocus(null);
        setRoot(await api.openProject(r));
        setStatus(await api.status());
        refreshRecents();
        return;
      }
      const paths = await api.pickRoots();
      if (paths.length === 0) return;
      setError(null);
      if (paths.length === 1) {
        selection.current += 1;
        setSel(null); setRelationship(null); setSource(null); setOverview(null); setFocus(null);
        setRoot(await api.openProject(paths[0]));
        setStatus(await api.status());
      } else {
        await api.watchProjects(paths);
      }
      refreshRecents();
    } catch (e) { fail(e); }
  };

  const addWatchedRepos = async (explicitPaths?: string[]) => {
    try {
      const paths = explicitPaths ?? (await api.pickRoots());
      if (paths.length === 0) return;
      setError(null);
      await api.watchProjects(paths);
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

  const close = async () => {
    try {
      await api.closeProject();
      selection.current += 1;
      setRemovingRoot(null);
      setRoot(null); setOverview(null); setStatus(null); setSel(null); setRelationship(null); setSource(null); setFocus(null);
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
        selection.current += 1;
        setRoot(null); setOverview(null); setStatus(null); setSel(null); setRelationship(null); setSource(null); setFocus(null);
      }
      setRecent(await api.recentProjects());
    } catch (e) { fail(e); }
    finally { setRemoving(false); }
  };

  const confirmRemoval = (path: string) => removingRoot === path && (
    <div className="confirm-box">
      <b>Remove from list?</b>
      <code>{path}</code>
      Watching will stop. The index, memory and settings will stay on disk.
      <div className="row">
        <button disabled={removing} onClick={() => void removeRepo(path)}>
          {removing ? "Removing…" : "Remove from list"}
        </button>
        <button disabled={removing} onClick={() => setRemovingRoot(null)}>Cancel</button>
      </div>
    </div>
  );

  // Poll status while a project is open (faster while indexing).
  const phase = status?.phase;
  useEffect(() => {
    if (!root || cleaning) return;
    const busy = isBusyPhase(phase);
    let active = true;
    const poll = async () => {
      try {
        const next = await api.status();
        if (!active) return;
        setStatus(next);
        if (next.phase === "ready") {
          const nextOverview = await api.overview();
          if (active) setOverview((current) => current?.revision === nextOverview.revision ? current : nextOverview);
        }
      } catch (e) { if (active) fail(e); }
    };
    void poll();
    const t = setInterval(poll, busy ? 400 : 1600);
    return () => { active = false; clearInterval(t); };
  }, [root, phase, fail, cleaning]);

  const select = useCallback(async (n: T.GraphNode) => {
    const request = ++selection.current;
    setSel(n);
    setRelationship(null);
    setSource(null);
    if (n.kind === "module") return;
    try {
      const next = await api.source(n.span.path, n.span.start_line, n.kind === "file" ? undefined : n.span.end_line);
      if (request === selection.current) setSource(next);
    } catch (e) { if (request === selection.current) fail(e); }
  }, [fail]);

  const selectEdge = useCallback(async (edge: T.GraphEdge) => {
    const request = ++selection.current;
    setSel(null); setSource(null); setRelationship(edge);
    const { path, start_line, end_line } = edge.evidence;
    try {
      const next = await api.source(path, Math.max(1, start_line - 2), end_line + 3);
      if (request === selection.current) setSource(next);
    } catch (e) { if (request === selection.current) fail(e); }
  }, [fail]);

  const pct = status && status.total > 0 ? Math.min(100, (status.current / status.total) * 100) : 0;
  const busy = isBusyPhase(phase);

  return (
    <div className="app">
      <aside className="side">
        <div className="brand">
          <span className="logo" aria-hidden="true" />CodeAtlas
          {recent.length > 0 && (
            <span className="watch-pill" title="Repositories actively watched in background">
              {watchingCount}/{recent.length} watching
            </span>
          )}
        </div>
        {!root ? (
          <section>
            <button className="primary wide" onClick={() => void addWatchedRepos()}>+ Add repositories…</button>
            <button className="wide" style={{ marginTop: 8 }} onClick={() => setShowConnectModal(true)}>
              Connect Agents &amp; CLI
            </button>
            <form className="project-path" onSubmit={(event) => {
              event.preventDefault();
              if (typedPath.trim()) {
                const p = typedPath.trim();
                setTypedPath("");
                void addWatchedRepos([p]);
              }
            }}>
              <input aria-label="Project folder path" placeholder="Or paste a repo path to watch" value={typedPath}
                onChange={(event) => setTypedPath(event.target.value)} />
              <button type="submit" disabled={!typedPath.trim()} aria-label="Add path">+</button>
            </form>
            <div className="sec-head">
              <h4>Repositories ({recent.length})</h4>
              {recent.length > 1 && (
                <button className="mini-btn" onClick={() => api.updateAllProjects().then(() => refreshRecents()).catch(fail)}>
                  Update all
                </button>
              )}
            </div>
            {recent.length === 0 && <p className="muted">No repositories added yet.</p>}
            {recent.map((r) => {
              const rBusy = isBusyPhase(r.phase);
              const dotClass = rBusy ? "busy" : r.phase === "error" ? "err" : (r.auto_update && r.indexed) ? "ok" : "off";
              return (
                <div key={r.root}>
                  <div className="recent-row">
                    <button className="recent" onClick={() => void open(r.root)} title={`${r.root}\n${r.message ?? ""}`}>
                      <div className="recent-title">
                        <i className={`mini-dot ${dotClass}`} />
                        <b>{r.name}</b>
                      </div>
                      <span>{r.root}</span>
                    </button>
                    <button className="recent-del" disabled={removing} title="Remove from list" aria-label={`Remove ${r.root} from list`}
                      onClick={() => setRemovingRoot(removingRoot === r.root ? null : r.root)}>×</button>
                  </div>
                  {confirmRemoval(r.root)}
                </div>
              );
            })}
          </section>
        ) : (
          <section>
            <div className="proj" title={root}><b>{overview?.name ?? root.split(/[\\/]/).pop()}</b><span>{root}</span></div>
            <div className="row">
              {busy
                ? <button onClick={() => api.cancelIndex().catch(fail)}>Cancel</button>
                : <button className="primary" onClick={() => api.startIndex().then(() => api.status().then(setStatus)).catch(fail)}>
                    {phase === "ready" ? "Update" : "Index"}
                  </button>}
              <button onClick={close} title="Return to repository list (background watching continues)">← All repos</button>
              <button className="recent-del" disabled={removing} title="Remove from list"
                onClick={() => setRemovingRoot(removingRoot === root ? null : root)}>Remove from list</button>
            </div>
            {confirmRemoval(root)}
            <div className={`status ${phase}`}>
              <div className="srow"><span className="dot" />{phase}<em>{busy ? `${status!.current}/${status!.total}` : ""}</em></div>
              {busy && <div className="bar"><i style={{ width: `${pct}%` }} /></div>}
              {status?.message && <p className="muted">{status.message}</p>}
            </div>
            <label className="switch">
              <input type="checkbox" checked={status?.auto_update ?? false}
                onChange={(e) => api.setAutoUpdate(e.target.checked).then(() => { api.status().then(setStatus); refreshRecents(); }).catch(fail)} />
              Auto-update on changes
            </label>
            {overview && <Stats o={overview} />}
            <ProjectMemory key={root} project={root} onError={fail} onRestore={() => setMemoryRevision(n => n + 1)} />
            <button className="wide" disabled={removing} onClick={() => {
              setRemovingRoot(null); setCleanupNotice(""); setCleaning(true);
            }}>Manage project data…</button>
            <GuideInstaller onError={fail} onOpenConnect={() => setShowConnectModal(true)} />
          </section>
        )}
        <div className="grow" />
        <div className="row app-actions">
          <button className="ghost" onClick={() => setTheme(theme === "dark" ? "light" : "dark")}>
            {theme === "dark" ? "☀ Light" : "☾ Dark"} theme
          </button>
          <button className="ghost" onClick={() => api.quit().catch(fail)}>Quit</button>
        </div>
      </aside>

      <main className="main">
        {cleanupNotice && <div className="notice" role="status" style={{overflowWrap:"anywhere"}}>
          {cleanupNotice} <button onClick={()=>setCleanupNotice("")}>Dismiss</button></div>}
        {error && <div className="error" role="alert">{error}<button onClick={() => setError(null)} aria-label="Dismiss">×</button></div>}
        {!root ? (
          recent.length === 0 ? (
            <div className="empty">
              <h2>Watch &amp; index your repositories</h2>
              <p>Add one or multiple repositories (Ctrl+Click in the folder picker). All enabled repositories auto-index in the background while CodeAtlas runs or sits in the system tray.</p>
              <div className="row" style={{ justifyContent: "center" }}>
                <button className="primary" onClick={() => void addWatchedRepos()}>+ Select repositories…</button>
                <button onClick={() => setShowConnectModal(true)}>Connect Agents…</button>
              </div>
            </div>
          ) : (
            <div className="scroll pad">
              <div className="dash-head">
                <div>
                  <h2>Watched Repositories ({watchingCount} active / {recent.length} total)</h2>
                  <p className="muted">All enabled repositories stay watched simultaneously while CodeAtlas is running or minimized to the system tray. Open Codex directly in any indexed repository folder to start chatting.</p>
                </div>
                <div className="dash-actions">
                  <button onClick={() => setShowConnectModal(true)}>Connect Agents</button>
                  <button onClick={() => api.updateAllProjects().then(() => refreshRecents()).catch(fail)}>Update all</button>
                  <button className="primary" onClick={() => void addWatchedRepos()}>+ Add repositories…</button>
                </div>
              </div>
              <div className="repo-grid">
                {recent.map((r) => {
                  const rBusy = isBusyPhase(r.phase);
                  const rPct = r.total && r.total > 0 ? Math.min(100, ((r.current ?? 0) / r.total) * 100) : 0;
                  const dotClass = rBusy ? "busy" : r.phase === "error" ? "err" : (r.auto_update && r.indexed) ? "ok" : "off";
                  const badgeText = rBusy
                    ? `${r.phase}${r.total ? ` ${r.current ?? 0}/${r.total}` : ""}`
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
                        <div className="repo-card-title" onClick={() => void open(r.root)} role="button" tabIndex={0}
                          onKeyDown={(e) => e.key === "Enter" && void open(r.root)}>
                          <b>{r.name}</b>
                          <span>{r.root}</span>
                        </div>
                        <span className={`repo-badge ${dotClass}`}><i className={`mini-dot ${dotClass}`} />{badgeText}</span>
                      </div>
                      {rBusy && <div className="bar"><i style={{ width: `${rPct}%` }} /></div>}
                      {r.message && <p className="muted repo-msg">{r.message}</p>}
                      <div className="repo-card-foot">
                        <label className="repo-watch-toggle">
                          <input type="checkbox" checked={Boolean(r.auto_update)}
                            onChange={(e) => void toggleRepoWatch(r.root, e.target.checked)} />
                          Auto-watch
                        </label>
                        <div className="repo-card-btns">
                          {rBusy ? (
                            <button onClick={() => api.cancelIndex(r.root).then(refreshRecents).catch(fail)}>Cancel</button>
                          ) : (
                            <button onClick={() => void triggerRepoIndex(r.root)}>{r.indexed ? "Update" : "Index"}</button>
                          )}
                          <button className="primary" onClick={() => void open(r.root)}>Open graph</button>
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )
        ) : (
          <>
            <nav className="tabs">{TABS.map((t) => <button key={t} className={t === tab ? "on" : ""} onClick={() => setTab(t)}>{t}</button>)}</nav>
            {phase !== "ready" && !busy && !overview && <div className="notice">Index the project to explore its graph.</div>}
            <div className="content">
              <div className="panel">
                {tab === "graph" && <GraphTab ready={phase === "ready" || overview !== null} overview={overview} dark={theme === "dark"} focus={focus} onSelect={select} onEdge={selectEdge} onError={fail} />}
                {tab === "search" && <SearchTab key={memoryRevision} onPick={select} onError={fail} />}
                {tab === "context" && <ContextTab key={memoryRevision} onError={fail} onPick={select} />}
                {tab === "changes" && <ChangesTab key={overview?.revision} onError={fail} />}
                {tab === "metrics" && <MetricsTab key={overview?.revision} onError={fail} />}
                {tab === "memory" && root && <MemoryTab key={root+memoryRevision} project={root} revision={overview?.revision} restored={memoryRevision}
                  onSource={async ({path,start_line,end_line}) => {
                    const request = ++selection.current;
                    setSel(null); setRelationship(null); setSource(null);
                    try {
                      const result = await api.source(path, start_line, end_line);
                      if (request === selection.current) setSource(result);
                    } catch (e) { if (request === selection.current) fail(e); }
                  }} />}
              </div>
              {(sel || relationship || source) && (
                <aside className="detail">
                  <button className="x" onClick={() => { selection.current += 1; setSel(null); setRelationship(null); setSource(null); }} aria-label="Close inspector">×</button>
                  {sel && <><h3>{sel.name}</h3>
                    <p className="muted">{sel.kind} · {sel.language}<br />{sel.span.path}:{sel.span.start_line}-{sel.span.end_line}</p>
                    <div className="row">
                      {(["calls", "impact", "tests"] as const).map((kind) => <button key={kind} onClick={() => {
                        setFocus({ id: sel.id, kind });
                        setTab("graph");
                      }}>{kind}</button>)}
                    </div></>}
                  {relationship && <><h3>{relationship.kind}</h3><p>{relationship.reason}</p>
                    <p className="muted">{relationship.confidence} · {relationship.evidence.path}:{relationship.evidence.start_line}</p></>}
                  {source?.stale && <div className="notice">Source changed since last index.</div>}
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
        selection.current++;
        setOverview(null); setStatus(null); setSel(null); setRelationship(null); setSource(null); setFocus(null);
        setError(null); setTab("graph"); setMemoryRevision(n=>n+1);
        if (result.removed) setRoot(null);
        setCleanupNotice([result.backup ? "Data deleted. Memory backup · "+result.backup : "Index cleared.",
          result.removed ? "Removed from list." : "Select Index to rebuild.", result.warning].filter(Boolean).join(" "));
        refreshRecents();
      }}/>}
      {showConnectModal && (
        <ConnectAgentsModal key={root} root={root} onClose={() => setShowConnectModal(false)} pending={pendingSetup} />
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
        {([["Files", o.files], ["Symbols", o.symbols], ["Edges", o.edges], ["Unresolved", o.unresolved]] as const)
          .map(([k, v]) => <div key={k}><b>{v.toLocaleString()}</b><span>{k}</span></div>)}
      </div>
      <p className="muted">rev {o.revision} · {date(o.indexed_at)}</p>
      <h4>Languages</h4>
      {langs.map(([l, n]) => (
        <div className="lang" key={l}><span>{l}</span><div className="bar"><i style={{ width: `${(n / total) * 100}%` }} /></div><em>{n}</em></div>
      ))}
      {Object.keys(o.coverage).length > 0 && <>
        <h4>Coverage</h4>
        {Object.entries(o.coverage).map(([k, v]) => <div className="lang" key={k}><span>{k}</span><em>{v} relations</em></div>)}
      </>}
      {!!o.dependency_cycles?.length && <details className="finding">
        <summary>{o.dependency_cycles.length} import cycles</summary>
        <ul>{o.dependency_cycles.map((files) => <li key={files.join("/")}>{files.join(", ")}</li>)}</ul>
      </details>}
      {!!o.possibly_unreferenced_symbols?.length && <details className="finding">
        <summary>{o.possibly_unreferenced_symbols.length} possibly unreferenced</summary>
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
    outside_git: "Outside Git", tracked: "Tracked by Git", ignored: "Ignored by Git",
    available: "Available to add", unavailable: "Git unavailable",
  };
  return (
    <details className="memory-info">
      <summary>Project memory · {status ? [status.mode, labels[status.status]].filter(Boolean).join(" · ") : "Checking Git…"}</summary>
      <MemoryModes project={project} onChange={() => {
        setPreview(undefined); setRefresh(v => v + 1); onRestore();
      }} />
      {status && <>
        <code>{status.path}</code>
        <p>New projects use local memory by default. Rebuilding the index cannot restore it.</p>
        {status.decisions_ignored !== null && <p>
          Tracked files: {status.tracked} · Available to add: {status.available}.
          {status.decisions_ignored === false && " Decisions may be added to Git."}
          {status.tracked > 0 && " Ignore rules do not untrack existing files."}
        </p>}
        {status.warning && <p role="alert">{status.warning}</p>}
        <button onClick={() => api.openMemoryFolder().catch(onError)}>Open memory folder</button>
        <button onClick={() => setRefresh(v => v + 1)}>Check Git again</button>
      </>}
      <MemoryBackup disabled={status?.mode==="Disabled"} onRestore={() => { setRefresh(v => v + 1); onRestore(); }} />
      {status?.mode !== "Shared" && <>
      <p>Some build tools only read the project .gitignore. Adding a rule changes this file for everyone who receives it.</p>
      {!preview ? <button disabled={busy} onClick={() => void changeIgnore()}>Preview .gitignore</button> :
        <div className="guide-confirm">
          <code>{preview.path}</code>
          <code>{preview.diff || "Rule already present"}</code>
          {preview.diff && <button disabled={busy} onClick={() => void changeIgnore(preview.token)}>Apply rule</button>}
          <button disabled={busy} onClick={() => setPreview(undefined)}>Cancel</button>
        </div>}
      </>}
    </details>
  );
}

function GuideInstaller({ onError, onOpenConnect }: { onError: (e: unknown) => void; onOpenConnect: () => void }) {
  const [scope, setScope] = useState<"project" | "global">("project");
  const [target, setTarget] = useState("agents");
  const [res, setRes] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);

  const runInstall = async () => {
    try {
      if (scope === "project") {
        const out = await api.installGuide(target);
        setRes(`${out.updated ? "Updated" : "Unchanged"}: ${out.path}`);
      } else {
        const list = await api.installGlobalGuide(target);
        setRes(list.map((g) => `${g.updated ? "Updated" : "Unchanged"}: ${g.path}`).join(" · ") || "No targets matched");
      }
    } catch (e) {
      onError(e);
    } finally {
      setConfirm(false);
    }
  };

  return (
    <div className="guide">
      <h4>Agent guide &amp; MCP</h4>
      <div className="row">
        <select aria-label="Guide scope" value={scope} onChange={(e) => {
          const nextScope = e.target.value as "project" | "global";
          setScope(nextScope);
          setTarget(nextScope === "project" ? "agents" : "detected");
          setConfirm(false);
        }}>
          <option value="project">Project</option>
          <option value="global">Global</option>
        </select>
        {scope === "project" ? (
          <select aria-label="Instruction file" value={target} onChange={(e) => { setTarget(e.target.value); setConfirm(false); }}>
            <option value="agents">AGENTS.md</option>
            <option value="claude">CLAUDE.md</option>
            <option value="gemini">GEMINI.md</option>
          </select>
        ) : (
          <select aria-label="Global agent rules" value={target} onChange={(e) => { setTarget(e.target.value); setConfirm(false); }}>
            <option value="detected">All detected</option>
            <option value="codex">Codex</option>
            <option value="claude">Claude Code</option>
            <option value="opencode">OpenCode</option>
            <option value="gemini">Antigravity</option>
          </select>
        )}
      </div>
      <div className="row">
        <button onClick={() => setConfirm(true)}>Add guide block</button>
        <button className="primary" onClick={onOpenConnect}>Connect MCP</button>
      </div>
      {confirm && <div className="guide-confirm">
        <p className="muted">
          {scope === "project"
            ? `Insert marked CodeAtlas block into project ${target.toUpperCase()}.md?`
            : `Insert marked CodeAtlas block into global (${target}) user instructions?`}
        </p>
        <button className="primary" onClick={() => void runInstall()}>Confirm</button>{" "}
        <button onClick={() => setConfirm(false)}>Cancel</button>
      </div>}
      {res && <p className="muted">{res}</p>}
    </div>
  );
}

function GraphTab({ ready, overview, dark, focus, onSelect, onEdge, onError }: {
  ready: boolean; overview: T.Overview | null; dark: boolean;
  focus: { id: string; kind: T.GraphKind } | null;
  onSelect: (n: T.GraphNode) => void; onEdge: (e: T.GraphEdge) => void; onError: (e: unknown) => void;
}) {
  const [req, setReq] = useState<T.GraphRequest>({
    kind: focus?.kind ?? "architecture", center: focus?.id, depth: 1, limit: 180,
  });
  const [filter, setFilter] = useState("");
  const [data, setData] = useState<T.GraphData | null>(null);
  const [loading, setLoading] = useState(false);
  const langs = useMemo(() => Object.keys(overview?.languages ?? {}), [overview]);
  const set = (p: Partial<T.GraphRequest>) => setReq((r) => ({ ...r, ...p }));
  useEffect(() => {
    if (focus) setReq((current) => ({ ...current, kind: focus.kind, center: focus.id }));
  }, [focus]);

  useEffect(() => {
    if (!ready) return;
    let active = true;
    setLoading(true);
    api.graph(req).then((graph) => { if (active) setData(graph); })
      .catch((e) => { if (active) onError(e); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [ready, req, overview?.revision, onError]);

  return (
    <div className="graphtab">
      <div className="toolbar">
        <select aria-label="Graph view" value={req.kind} onChange={(e) => set({ kind: e.target.value as T.GraphKind })}>
          {KINDS.map((k) => <option key={k}>{k}</option>)}
        </select>
        <select aria-label="Language" value={req.language ?? ""} onChange={(e) => set({ language: e.target.value || undefined })}>
          <option value="">all languages</option>{langs.map((l) => <option key={l}>{l}</option>)}
        </select>
        <select aria-label="Evidence level" value={req.confidence ?? ""} onChange={(e) => set({ confidence: (e.target.value || undefined) as T.Confidence | undefined })}>
          <option value="">Any confidence</option><option value="explicit">Explicit</option>
          <option value="resolved">Resolved</option><option value="inferred">Inferred</option>
        </select>
        <select aria-label="Group nodes" value={req.group ?? ""} onChange={(e) => set({ group: e.target.value || undefined })}>
          <option value="">No groups</option><option value="module">By module</option>
          <option value="directory">By directory</option><option value="language">By language</option>
        </select>
        <label>Depth <input type="number" min={1} max={4} value={req.depth ?? 1} onChange={(e) => set({ depth: +e.target.value })} /></label>
        <label>Limit <input type="number" min={10} max={500} step={10} value={req.limit ?? 180} onChange={(e) => set({ limit: +e.target.value })} /></label>
        <input className="grow" aria-label="Graph search" placeholder="Find in graph…" value={filter}
          onChange={(e) => setFilter(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && set({ query: filter.trim() || undefined, center: undefined })} />
        {req.center && <button onClick={() => set({ center: undefined })}>Clear focus</button>}
      </div>
      <div className="graphwrap">
        {loading && <div className="overlay">Loading…</div>}
        {data && data.nodes.length === 0 && !loading && <div className="overlay">No nodes for this view.</div>}
        <Suspense fallback={<div className="overlay">Loading graph…</div>}>
          <GraphView data={data} dark={dark} onSelect={onSelect} onExpand={(n) => set({ center: n.id })} onEdge={onEdge} />
        </Suspense>
        {data && <div className="legend">
          {data.nodes.length} nodes · {data.edges.length} edges
          {data.unresolved.length > 0 && <details>
            <summary>{data.unresolved.length} unresolved</summary>
            <ul>{data.unresolved.slice(0, 15).map((entry, index) => <li key={index}>
              {entry.query} · {entry.evidence.path}:{entry.evidence.start_line}
            </li>)}</ul>
          </details>}
          {data.truncated && <b> · truncated</b>}
          <span className="muted"> — click: source, double-click: focus</span>
        </div>}
      </div>
    </div>
  );
}

function SearchTab({ onPick, onError }: { onPick: (n: T.GraphNode) => void; onError: (e: unknown) => void }) {
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<T.SearchHit[] | null>(null);
  const go = () => q.trim() && api.search(q.trim()).then(setHits).catch(onError);
  return (
    <div className="scroll">
      <div className="toolbar"><input className="grow" autoFocus placeholder="Search symbols and files…" value={q}
        onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => e.key === "Enter" && go()} /><button className="primary" onClick={go}>Search</button></div>
      {hits?.length === 0 && <p className="muted pad">No results.</p>}
      {hits?.map((h) => (
        <button key={h.node.id} className="hit" onClick={() => onPick({ ...h.node, span: h.evidence })}>
          <b>{h.node.name}</b><span className="tag">{h.node.kind}</span><span className="muted">{h.evidence.path}:{h.evidence.start_line}</span>
          <code>{h.snippet}</code><em>{h.reason}</em>
        </button>
      ))}
    </div>
  );
}

function ContextTab({ onError, onPick }: { onError: (e: unknown) => void; onPick: (node: T.GraphNode) => void }) {
  const [q, setQ] = useState("");
  const [max, setMax] = useState(1200);
  const [res, setRes] = useState<T.ContextResult | null>(null);
  const go = () => q.trim() && api.context(q.trim(), max).then(setRes).catch(onError);
  return (
    <div className="scroll">
      <div className="toolbar">
        <input className="grow" placeholder="Describe the task or symptom (any language)…" value={q}
          onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => e.key === "Enter" && go()} />
        <label>BPE budget <input type="number" min={250} step={250} value={max} onChange={(e) => setMax(+e.target.value)} /></label>
        <button className="primary" onClick={go}>Build</button>
        {res?.acf && <button onClick={() => navigator.clipboard.writeText(res.acf!).catch(onError)}>Copy ACF</button>}
        {res && <button onClick={() => navigator.clipboard.writeText(JSON.stringify(res, null, 2)).catch(onError)}>Copy JSON</button>}
      </div>
      {res && <div className="pad">
        {res.stale && <div className="notice">Index is stale; results may be outdated.</div>}
        <p className="muted">{res.estimated_tokens}/{res.max_tokens} BPE tokens ({res.level ?? "L2"} ACF) · {res.hits.length} targets · rev {res.revision} · {date(res.indexed_at)}</p>
        {res.acf && <details open><summary><b>Compact Agent Payload (ACF)</b></summary><pre className="code"><code>{res.acf}</code></pre></details>}
        {res.hits.map((hit) => <button key={hit.node.id} className="hit" onClick={() => onPick({ ...hit.node, span: hit.evidence })}>
          <b>{hit.node.name}</b><span className="tag">{hit.evidence.path}:{hit.evidence.start_line}</span>
          <code>{hit.snippet}</code><em>{hit.reason}</em>
        </button>)}
      </div>}
    </div>
  );
}

function ChangesTab({ onError }: { onError: (e: unknown) => void }) {
  const [rows, setRows] = useState<T.ChangeEntry[] | null>(null);
  useEffect(() => { api.changes(50).then(setRows).catch(onError); }, [onError]);
  if (!rows) return <p className="muted pad">Loading…</p>;
  if (!rows.length) return <p className="muted pad">No recorded changes.</p>;
  return (
    <div className="scroll"><table className="tbl"><thead><tr><th>Revision</th><th>Indexed</th><th>Added</th><th>Modified</th><th>Removed</th></tr></thead>
      <tbody>{rows.map((r) => <tr key={r.revision}><td><details>
        <summary>{r.revision}</summary>
        {Object.entries(r.paths).map(([action, paths]) => <div key={action}><b>{action}</b><ul>{paths.map((path) => <li key={path}>{path}</li>)}</ul></div>)}
        {Object.entries(r.architecture ?? {}).map(([action, edges]) => <div key={"architecture:" + action}>
          <b>Architecture · {action}</b><ul>{edges.map((edge) => <li key={edge}>{edge}</li>)}</ul>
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
  if (!m) return <p className="muted pad">Loading…</p>;
  const report = m.benchmark;
  const sum = report?.summary;
  const live = m.agent_benchmark;
  const count = (n?: number | null) => n == null ? "No data" : n.toLocaleString();
  const delta = (base: number, actual: number) => {
    if (!Number.isFinite(base) || !Number.isFinite(actual)) return <span>No data</span>;
    const diff = base - actual;
    const pct = base > 0 ? (Math.abs(diff) * 100 / base).toFixed(1) + "%" : "N/A";
    return <span className={diff > 0 ? "add" : diff < 0 ? "rem" : ""}>
      {diff === 0 ? "No change" : diff > 0 ? "Saved" : "Extra spent"} · {count(Math.abs(diff))} BPE ({pct})
    </span>;
  };
  return (
    <div className="scroll pad">
      <div className="metric-grid">
        <div><small>Full source estimate · bytes / 4</small><strong>{count(m.estimated_full_source_tokens)}</strong></div>
        <div><small>Last index duration</small><strong>{m.latest ? count(m.latest.duration_ms) + " ms" : "No data"}</strong></div>
        <div><small>Semantic ONNX vectors</small><strong>{m.semantic_enabled ? count(m.symbol_vectors) : "Disabled"}</strong></div>
        <div><small>Project memory items</small><strong>{count(m.memory_entries)}</strong></div>
      </div>
      <h4>Retrieval · L2 context</h4>
      {report && sum && Array.isArray(report.cases) ? <>
        <p className="muted">benchmark.json · CodeAtlas {report.version ?? "unknown version"} · {report.generated_at ? date(report.generated_at) : "date unavailable"} ·
          {" "}revision {report.revision ?? "—"} · {report.cases.length} tasks · set {report.case_set?.slice(0, 12) ?? "unknown"} · budget {count(report.max_tokens)} · {report.tokenizer}</p>
        {m.latest && report.revision != null && report.revision !== m.latest.revision && <p className="mod">This report covers an earlier index revision.</p>}
        <div className="metric-grid">
          <div><small>ACF · focus paths</small><strong>{count(sum.total_atlas_bpe_tokens)} BPE · {sum.atlas_path_recall}</strong></div>
          <div><small>{report.baseline ?? "Baseline"} · excerpts</small><strong>{count(sum.total_rg_bpe_tokens)} BPE · {sum.rg_path_recall}</strong></div>
          <div><small>Difference from baseline</small><strong>{delta(sum.total_rg_bpe_tokens, sum.total_atlas_bpe_tokens)}</strong></div>
        </div>
        <p className="muted">Read BPE estimates the suggested source lines with overlaps removed. Session usage is measured separately.</p>
        <table className="tbl"><thead><tr><th>Task</th><th>Focus / with reads / baseline</th><th>ACF / baseline</th><th>Read BPE</th><th>Difference</th></tr></thead>
          <tbody>{report.cases.map(({query, codeatlas: a, ripgrep: b, expected_path_count: n}, i) =>
            <tr key={i}><td>{query}<br /><small>{Math.round(a.milliseconds)} ms / {Math.round(b.milliseconds)} ms</small></td>
              <td>{a.path_hits}/{n} · {a.focus_or_read_hits == null ? "—" : a.focus_or_read_hits + "/" + n} · {b.path_hits}/{n}</td>
              <td>{count(a.estimated_context_tokens)} / {count(b.estimated_context_tokens)}</td><td>{count(a.read_bpe_tokens)}</td>
              <td>{delta(b.estimated_context_tokens, a.estimated_context_tokens)}</td></tr>)}</tbody></table>
      </> : <p>No retrieval data. Save a JSON array such as <code>{'[{"query":"entry point","expected_paths":["src/main.rs"]}]'}</code> in cases.json,
        or choose an existing file with <code>codeatlas benchmark --cases cases.json --max-tokens 1500</code> in this project. Reopen Metrics after running.</p>}
      <h4>Codex sessions · actual usage</h4>
      {live?.format === "paired-v1" && Array.isArray(live.runs) ? <>
        <p className="muted">agent_benchmark.json · {live.model} · {live.client} · {live.codeatlas} · {date(live.generated_at)} · {live.revision.slice(0, 10)} ·
          {" "}set {live.suite.slice(0, 12)} · requested budget {live.budget}. Cached tokens are included in input.</p>
        <table className="tbl"><thead><tr><th>Task / arm</th><th>Input</th><th>Cached</th><th>Output</th><th>MCP / shell</th><th>Seconds</th><th>Check</th></tr></thead>
          <tbody>{live.runs.map((r,i) => <tr key={i}><td>{r.task} · {r.arm}</td><td>{count(r.input_tokens)}</td>
            <td>{count(r.cached_input_tokens)}</td><td>{count(r.output_tokens)}</td><td>{count(r.mcp)} / {count(r.shell)}</td>
            <td>{count(r.wall_s)}</td><td>{r.success ? "Pass" : "Fail"}</td></tr>)}</tbody></table>
      </> : <p className="muted">No paired session data. Load a paired-v1 report as .codeatlas/metrics/agent_benchmark.json. Live runs consume Codex quota.</p>}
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
