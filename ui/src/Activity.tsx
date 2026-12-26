import { useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { ActivityEvent } from "./types";

const russian = navigator.language.startsWith("ru");
const unknown = russian ? "Клиент неизвестен" : "Unknown client";
const sample = russian ? "Вызови atlas_context для текущего проекта и покажи найденный файл" :
  "Call atlas_context for the current project and show the file it found.";
const time = (event: ActivityEvent) => new Date(event.time).toLocaleString();
const client = (event: ActivityEvent) => event.client ?? unknown;
const ms = (us: number) => (us / 1000).toLocaleString(undefined, { maximumFractionDigits: 2 }) + " ms";
const isCall = (e: ActivityEvent) => e.operation.startsWith("atlas_") || e.operation === "unknown_tool";

export function Activity({ diagnose }: { diagnose: (project: string) => void }) {
  const [data, setData] = useState<Awaited<ReturnType<typeof api.activity>>>();
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [project, setProject] = useState("");
  const [who, setWho] = useState("");
  const [hours, setHours] = useState(24);
  const generation = useRef(0);
  const saving = useRef(false);

  async function update(action: Parameters<typeof api.activity>[0]) {
    if (saving.current) return;
    const id = ++generation.current;
    saving.current = action !== "read";
    setBusy(saving.current);
    try {
      const next = await api.activity(action);
      if (id !== generation.current) return;
      setData(next);
      setError(false);
      if (action === "clear") { setProject(""); setWho(""); }
    } catch {
      if (id === generation.current) setError(true);
    } finally {
      if (id === generation.current) { saving.current = false; setBusy(false); }
    }
  }
  useEffect(() => {
    void update("read");
    const timer = setInterval(() => { if (!document.hidden) void update("read"); }, 4000);
    return () => { ++generation.current; clearInterval(timer); };
  }, []);

  const events = data?.events ?? [];
  const clients = new Set(events.map(client));
  const projects = new Set(events.flatMap(e => e.project ? [e.project] : []));
  const cutoff = Date.now() - hours * 3600000;
  const rows = events.filter(e => (!hours || e.time >= cutoff) && (!project || e.project === project)
    && (!who || who === client(e))).reverse();
  const calls = rows.filter(isCall);
  const errors = calls.filter(e => e.error).length;
  const last = calls.find(e => !e.error);
  const active = new Set(calls.flatMap(e => e.project ? [e.project] : []));
  const durations = calls.map(e => e.duration_us).sort((a, b) => a - b);
  const mid = Math.floor(durations.length / 2);
  const median = durations.length % 2 ? durations[mid] : (durations[mid - 1] + durations[mid]) / 2;
  const enabled = data?.enabled;
  return <section className="activity" aria-label="MCP activity">
    <div className="activity-line">
      <strong>MCP activity</strong>
      <span className="muted">{error ? "Status unavailable" : !data ? "Loading…" : enabled ? "Recording locally" : "Recording off"}</span>
      <button className="activity-right" onClick={() => diagnose(project)}>Diagnostics</button>
      {data && <button disabled={busy} onClick={() => void update(enabled ? "disable" : "enable")}>
        {enabled ? "Disable logging" : "Enable logging"}
      </button>}
    </div>
    <p className="muted">Last 200 local events · project paths, client, tool, time, duration and result codes. No prompts or responses. Busy or unavailable storage may skip events.</p>
    {error && <p role="alert">Could not access activity. Check local storage and retry. {data && "Showing the last snapshot."}</p>}
    {(enabled || events.length > 0) && <>
      <div className="activity-line">
        <select aria-label="Activity period" value={hours} onChange={e => setHours(Number(e.target.value))}>
          <option value={1}>Last hour</option><option value={24}>Last 24 hours</option>
          <option value={168}>Last 7 days</option><option value={0}>All retained</option>
        </select>
        <select aria-label="Activity project" value={project} onChange={e => setProject(e.target.value)}>
          <option value="">All projects</option>
          {[...projects].map(p => <option key={p}>{p}</option>)}
          {project && !projects.has(project) && <option>{project}</option>}
        </select>
        <select aria-label="Activity client" value={who} onChange={e => setWho(e.target.value)}>
          <option value="">All clients</option>
          {[...clients].map(c => <option key={c}>{c}</option>)}
          {who && !clients.has(who) && <option>{who}</option>}
        </select>
        {events.length > 0 && (confirm ? <>
          <button disabled={busy} onClick={() => { setConfirm(false); void update("clear"); }}>Clear all projects</button>
          <button onClick={() => setConfirm(false)}>Cancel</button>
        </> : <button className="activity-right" onClick={() => setConfirm(true)}>Clear history</button>)}
      </div>
      <div className="activity-line activity-stats">
        <span><b>{active.size}</b> active {active.size === 1 ? "project" : "projects"}</span>
        <span><b>{calls.length}</b> tool {calls.length === 1 ? "call" : "calls"}</span>
        <span><b>{errors}</b> {errors === 1 ? "error" : "errors"}</span>
        <span><b>{calls.length ? ms(median) : "—"}</b> median</span>
      </div>
      {active.size > 0 && <p className="muted">Observed in this period · {[...active].join(" · ")}</p>}
      {calls.length ? <>
        <div>Last call · {calls[0].operation} · {client(calls[0])} · {time(calls[0])}</div>
        <div>Last success · {last ? [last.operation, client(last), time(last)].join(" · ") : "—"}</div>
      </> : <p>No tool calls in this view. Check filters and logging. Your agent may choose another tool. Try asking <em>“{sample}”</em></p>}
      <details>
        <summary>Event details ({rows.length})</summary>
        <p className="muted">Newest first. Setup, tool discovery and diagnostic checks are excluded from call statistics.</p>
        <div className="activity-events">
          {rows.map((e, i) => <div key={i}>
            <time>{time(e)}</time> · {client(e)} · <strong>{e.operation}</strong> · {ms(e.duration_us)} ·
            <b style={{ color: e.error ? "var(--err)" : "var(--ok)" }}> {e.error ?? "OK"}</b>
            <div>{e.project ?? "No project selected"}</div>
          </div>)}
        </div>
      </details>
    </>}
  </section>;
}
