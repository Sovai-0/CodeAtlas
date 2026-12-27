import { Fragment, useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { api, errMsg } from "./api";
import { locale, message, tr } from "./i18n";
import { ProjectPath } from "./ProjectPath";
import type { RecentProject as Repo, Phase } from "./types";

export const isBusyPhase = (phase?: Phase) =>
  phase === "scanning" || phase === "indexing" || phase === "embedding";
export const needsAttention = (r: Repo) => r.phase === "error" || !!r.watch_error;
const paused = (r: Repo) => !r.watching && !needsAttention(r) && !isBusyPhase(r.phase);
const id = (r: Repo) => r.key ?? r.root;
const parent = (r: Repo) => r.root.slice(0, Math.max(r.root.lastIndexOf("/"), r.root.lastIndexOf("\\"))) || "/";
const fold = (s: string) => /Win|Mac/.test(navigator.platform) ? s.toLowerCase() : s;

export function useProjects(root: string | null, fail: (e: unknown) => void) {
  const [recent, setRecent] = useState<Repo[]>([]);
  const refresh = useRef<() => void>(() => {});
  const inProject = useRef(false);
  useEffect(() => { inProject.current = !!root; }, [root]);
  useEffect(() => {
    let active = true, pending = false, again = false;
    let timer: number;
    const read = async () => {
      if (pending) { again = true; return; }
      pending = true;
      clearTimeout(timer);
      let busy = false;
      try {
        const rows = await api.recentProjects();
        if (active && !again) setRecent(rows);
        busy = rows.some(r => isBusyPhase(r.phase));
      } catch (e) { if (active) fail(e); }
      finally {
        pending = false;
        if (active) {
          timer = window.setTimeout(read, again ? 0 : inProject.current ? 3000 : busy ? 500 : 1800);
          again = false;
        }
      }
    };
    refresh.current = read;
    timer = window.setTimeout(read, 0);
    return () => { active = false; clearTimeout(timer); };
  }, [fail]);
  const refreshRecents = useCallback(() => refresh.current(), []);
  return { recent, refreshRecents };
}

type Action = "Pause" | "Resume" | "Update";
type Failure = { root: string; reason: string };
type Report = { action: Action; done: number; total: number; failures: Failure[] };

// Keep results across navigation. Freeze the exact roots before the first IPC call.
export function useBatch(refresh: () => void) {
  const [report, setReport] = useState<Report>();
  const running = useRef(false);
  async function run(action: Action, roots: string[]) {
    if (running.current || !roots.length) return;
    running.current = true;
    const targets = [...new Set(roots)];
    const result: Report = { action, total: targets.length, done: 0, failures: [] };
    setReport({ ...result });
    for (const root of targets) {
      try {
        if (action === "Update") await api.startIndex(root, true);
        else await api.setAutoUpdate(action === "Resume", root, true);
      } catch (e) {
        result.failures = [...result.failures, { root, reason: errMsg(e) }];
      }
      result.done++;
      setReport({ ...result });
    }
    running.current = false;
    refresh();
  }
  const busy = !!report && report.done < report.total;
  const notice = report && <div className="batch-result" role="status">
    <b>{tr(report.action)} · {report.done}/{report.total}</b>
    <span>{tr("Completed")} · {report.done - report.failures.length}</span>
    <span>{tr("Failed")} · {report.failures.length}</span>
    {!busy && !!report.failures.length && <button onClick={() => run(report.action, report.failures.map(f => f.root))}>
      {tr("Retry failed projects")}
    </button>}
    {!busy && <button onClick={() => setReport(undefined)}>{tr("Dismiss")}</button>}
    {!!report.failures.length && <Failures rows={report.failures} />}
  </div>;
  return { run, busy, notice };
}

export function Failures({ rows }: { rows: Failure[] }) {
  return <ul className="project-errors">{rows.map(({root, reason}, i) =>
    <li key={i}><code>{root}</code> · {message(reason)}</li>)}</ul>;
}

const filters = {
  "All states": () => true,
  "error": needsAttention,
  "Paused": paused,
  "Updating": (r: Repo) => isBusyPhase(r.phase),
  "Never indexed": (r: Repo) => r.available !== false && !r.indexed,
};

type Props = {
  recent: Repo[];
  batch: ReturnType<typeof useBatch>;
  add: () => void;
  open: (root: string, tab?: "memory") => void;
  watch: (root: string, enabled: boolean) => void;
  update: (root: string) => void;
  cancel: (root: string) => void;
  actions: (root: string) => ReactNode;
};

export function Repositories({ recent, batch, add, open, watch, update, cancel, actions }: Props) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<keyof typeof filters>("All states");
  const [sort, setSort] = useState(() => localStorage.getItem("projectOrder") || "Last opened");
  const [group, setGroup] = useState(() => localStorage.getItem("groupProjects") === "1");
  const [pins, setPins] = useState(() => new Set(recent.filter(r => localStorage.getItem("pin:"+id(r))).map(id)));
  const [selection, setSelection] = useState(new Set<string>());
  const toggle = (items: Set<string>, key: string) => {
    const next = new Set(items);
    if (!next.delete(key)) next.add(key);
    return next;
  };
  const term = fold(query.trim());
  const shown = recent.filter(r => filters[filter](r) && (fold(r.name).includes(term) || fold(r.root).includes(term)));
  const byName = new Intl.Collator(locale, {numeric:true});
  const opened = new Map(shown.map(r => [id(r), Number(localStorage.getItem("opened:"+id(r)))]));
  shown.sort((a,b) => {
    const folder = group ? byName.compare(parent(a), parent(b)) : 0;
    const pinned = Number(pins.has(id(b))) - Number(pins.has(id(a)));
    return folder || pinned || (sort === "Name" ? byName.compare(a.name,b.name)
      : sort === "Last indexed" ? (b.last?.indexed_at ?? 0) - (a.last?.indexed_at ?? 0)
      : (opened.get(id(b)) ?? 0) - (opened.get(id(a)) ?? 0));
  });
  const selected = recent.filter(r => selection.has(id(r))).map(r => r.root);
  const hidden = selected.length - shown.filter(r => selection.has(id(r))).length;
  const duplicates = new Set<string>();
  const names = new Set<string>();
  for (const r of recent) {
    if (names.has(fold(r.name))) duplicates.add(fold(r.name));
    names.add(fold(r.name));
  }
  return <>
    <div className="dash-actions">
      <input type="search" placeholder={tr("Find repository…")} aria-label={tr("Find repository")} value={query} onChange={e => setQuery(e.target.value)} />
      <button disabled={batch.busy} onClick={() => batch.run("Update", recent.map(r => r.root))}>{tr("Update all")} ({recent.length})</button>
      <button className="primary" disabled={batch.busy} onClick={add}>{tr("+ Add repositories…")}</button>
    </div>
    <div className="repo-tools">
      <select aria-label={tr("Filter by status")} value={filter} onChange={e => setFilter(e.target.value as keyof typeof filters)}>
        {Object.keys(filters).map(f => <option key={f} value={f}>{tr(f)}</option>)}
      </select>
      <label>{tr("Sort by")} <select value={sort} onChange={e => {
        setSort(e.target.value); localStorage.setItem("projectOrder", e.target.value);
      }}>
        {["Last opened","Name","Last indexed"].map(s => <option key={s} value={s}>{tr(s)}</option>)}
      </select></label>
      <label><input type="checkbox" checked={group} onChange={e => {
        setGroup(e.target.checked); localStorage.setItem("groupProjects", e.target.checked ? "1" : "0");
      }} />{tr("Group by folder")}</label>
    </div>
    <p className="counts">
      <span>{tr("Total ·")} {recent.length}</span><span>{tr("Watching ·")} {recent.filter(r => r.watching).length}</span>
      <span>{tr("Paused ·")} {recent.filter(paused).length}</span><span>{tr("Errors ·")} {recent.filter(needsAttention).length}</span>
    </p>
    <div className="repo-tools selection">
      {shown.length > 0 && shown.length < recent.length &&
        <button onClick={() => setSelection(new Set(shown.map(id)))}>{tr("Filtered projects")} ({shown.length})</button>}
      <button onClick={() => setSelection(new Set(recent.map(id)))}>{tr("All projects")} ({recent.length})</button>
      {!!selected.length && <>
        <button onClick={() => setSelection(new Set())}>{tr("Clear selection")}</button>
        <strong>{tr("Selected")} · {selected.length}{hidden > 0 && " · " + tr("Hidden") + " " + hidden}</strong>
        {(["Pause","Resume","Update"] as const).map(action =>
          <button key={action} disabled={batch.busy} onClick={() => batch.run(action, selected)}>
            {tr(action === "Update" ? "Update selected" : action)} ({selected.length})
          </button>)}
      </>}
    </div>
    {!shown.length && <p>{tr("No repositories match.")}</p>}
    <div className="repo-grid">
      {shown.map((r, i) => {
        const key = id(r);
        const busy = isBusyPhase(r.phase);
        const error = needsAttention(r);
        const unavailable = r.available === false;
        const status = error ? "error" : busy ? r.phase! : r.watching ? "watching · ready" :
          r.indexed ? "paused · indexed" : "not indexed";
        const pin = pins.has(key);
        return <Fragment key={key}>
          {group && (!i || parent(shown[i-1]) !== parent(r)) && <h3 className="parent-folder">{parent(r)}</h3>}
          <section className="repo-card">
          <div className="repo-card-top">
            <label className="repo-card-title">
              <input type="checkbox" checked={selection.has(key)} aria-label={tr("Select")+" "+r.root}
                onChange={() => setSelection(toggle(selection,key))} />
              <b title={r.name}>{r.name}</b>
            </label>
            <button className="mini-btn" aria-pressed={pin} onClick={() => {
              if (pin) localStorage.removeItem("pin:"+key);
              else localStorage.setItem("pin:"+key, "1");
              setPins(toggle(pins,key));
            }}>{tr(pin ? "Unpin" : "Pin")}</button>
            <span className={"repo-badge "+(error ? "err" : r.watching ? "ok" : "off")}>
              {error ? "⚠" : busy ? "◷" : r.watching ? "✓" : "Ⅱ"} {tr(status)}
            </span>
          </div>
          {!group && duplicates.has(fold(r.name)) && <small className="parent-folder">{parent(r)}</small>}
          <ProjectPath path={r.root} />
          {busy && <div className="repo-progress">
            {tr("Elapsed")} · {((r.elapsed_ms ?? 0)/1000).toFixed(1)} {tr("s")} · {r.current}/{r.total}
            <div className="bar"><i style={{width: Math.min(100, 100*(r.current ?? 0)/(r.total || 1))+"%"}} /></div>
          </div>}
          <div className="revision">
            <span>{tr("Last indexed")} · {r.last ? new Date(r.last.indexed_at*1000).toLocaleString(locale) : "—"}</span>
            <span>{tr("Duration")} · {r.last ? r.last.duration_ms+" "+tr("ms") : "—"}</span>
            <span>{tr("Database")} · {r.database_bytes == null ? "—" : (r.database_bytes/1048576).toLocaleString(locale,{maximumFractionDigits:2})+" MiB"}</span>
            <span title={tr("Changes in the last indexed revision")}>{tr("Last revision")} · {r.last ?
              "+"+r.last.added+" / ~"+r.last.modified+" / −"+r.last.removed : "—"}</span>
          </div>
          {r.message && <p className={r.phase === "error" ? "error" : "muted repo-msg"}>{message(r.message)}</p>}
          {r.watch_error && <p className="error">{tr("Watcher unavailable")} · {r.watch_error}</p>}
          {r.auto_update && !r.watching && !busy && !unavailable &&
            <button disabled={batch.busy} onClick={() => watch(r.root,true)}>{tr("Retry watcher")}</button>}
          <div className="repo-card-foot">
            <label className="repo-watch-toggle">
              <input type="checkbox" checked={!!r.auto_update} disabled={unavailable || batch.busy}
                onChange={e => watch(r.root,e.target.checked)} />{tr("Auto-watch preference")}
            </label>
            {!unavailable && <div className="repo-card-btns">
              {busy ? <button onClick={() => cancel(r.root)}>{tr("Cancel")}</button> :
                <button disabled={batch.busy} onClick={() => update(r.root)}>{tr(error ? "Retry" : r.indexed ? "Update" : "Index")}</button>}
              <button onClick={() => open(r.root, "memory")}>{tr("Memory")}</button>
              <button className="primary" onClick={() => open(r.root)}>{tr("Open graph")}</button>
            </div>}
          </div>
          {actions(r.root)}
          </section>
        </Fragment>;
      })}
    </div>
  </>;
}
