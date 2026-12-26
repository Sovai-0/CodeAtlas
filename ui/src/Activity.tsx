import { tr, locale } from "./i18n";
import { useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { ActivityEvent } from "./types";

const time = (event: ActivityEvent) => new Date(event.time).toLocaleString(locale);
const client = (event: ActivityEvent) => event.client ?? tr("Unknown client");
const ms = (us: number) => (us / 1000).toLocaleString(locale, { maximumFractionDigits: 2 }) + " " + tr("ms");
const isCall = (e: ActivityEvent) => e.operation.startsWith("atlas_") || e.operation === "unknown_tool";

export function Activity({ diagnose, compact }: { diagnose: (project: string) => void; compact?: boolean }) {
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
  if (compact) return <section className="summary-line">
    <b>{tr("Recent calls")}</b>
    {error ? <span>{tr("Status unavailable")}</span> : !data ? <span>{tr("Loading…")}</span> :
      !enabled ? <span>{tr("Recording off")}</span> : calls.length === 0 ? <span>{tr("No calls in the last 24 hours")}</span> :
      <div>{calls.slice(0, 3).map((e, i) => <div key={i}>{client(e)} · {e.operation} · {time(e)} · {e.error ?? "OK"}</div>)}</div>}
    <button onClick={() => diagnose("")}>{tr("View activity")}</button>
  </section>;
  return <section className="activity" aria-label={tr("MCP activity")}>
    <div className="activity-line">
      <strong>{tr("MCP activity")}</strong>
      <span className="muted">{error ? tr("Status unavailable") : !data ? tr("Loading…") : enabled ? tr("Recording locally") : tr("Recording off")}</span>
      <button className="activity-right" onClick={() => diagnose(project)}>{tr("Diagnostics")}</button>
      {data && <button disabled={busy} onClick={() => void update(enabled ? "disable" : "enable")}>
        {enabled ? tr("Disable logging") : tr("Enable logging")}
      </button>}
    </div>
    <p className="muted">{tr("Last 200 local events · project paths, client, tool, time, duration and result codes. No prompts or responses. Busy or unavailable storage may skip events.")}</p>
    {error && <p role="alert">{tr("Could not access activity. Check local storage and retry.")} {data && tr("Showing the last snapshot.")}</p>}
    {(enabled || events.length > 0) && <>
      <div className="activity-line">
        <select aria-label={tr("Activity period")} value={hours} onChange={e => setHours(Number(e.target.value))}>
          <option value={1}>{tr("Last hour")}</option><option value={24}>{tr("Last 24 hours")}</option>
          <option value={168}>{tr("Last 7 days")}</option><option value={0}>{tr("All retained")}</option>
        </select>
        <select aria-label={tr("Activity project")} value={project} onChange={e => setProject(e.target.value)}>
          <option value="">{tr("All projects")}</option>
          {[...projects].map(p => <option key={p}>{p}</option>)}
          {project && !projects.has(project) && <option>{project}</option>}
        </select>
        <select aria-label={tr("Activity client")} value={who} onChange={e => setWho(e.target.value)}>
          <option value="">{tr("All clients")}</option>
          {[...clients].map(c => <option key={c}>{c}</option>)}
          {who && !clients.has(who) && <option>{who}</option>}
        </select>
        {events.length > 0 && (confirm ? <>
          <button disabled={busy} onClick={() => { setConfirm(false); void update("clear"); }}>{tr("Clear all projects")}</button>
          <button onClick={() => setConfirm(false)}>{tr("Cancel")}</button>
        </> : <button className="activity-right" onClick={() => setConfirm(true)}>{tr("Clear history")}</button>)}
      </div>
      <div className="activity-line activity-stats">
        <span><b>{active.size}</b> {tr(active.size === 1 ? "active project" : "active projects")}</span>
        <span><b>{calls.length}</b> {tr(calls.length === 1 ? "tool call" : "tool calls")}</span>
        <span><b>{errors}</b> {tr(errors === 1 ? "error" : "errors")}</span>
        <span><b>{calls.length ? ms(median) : "—"}</b> {tr("median")}</span>
      </div>
      {active.size > 0 && <p className="muted">{tr("Observed in this period ·")} {[...active].join(" · ")}</p>}
      {calls.length ? <>
        <div>{tr("Last call ·")} {calls[0].operation} · {client(calls[0])} · {time(calls[0])}</div>
        <div>{tr("Last success ·")} {last ? [last.operation, client(last), time(last)].join(" · ") : "—"}</div>
      </> : <p>{tr("No tool calls in this view. Check filters and logging. Your agent may choose another tool. Try asking")} <em>“{tr("Call atlas_context for the current project and show the file it found.")}”</em></p>}
      <details>
        <summary>{tr("Event details (")}{rows.length})</summary>
        <p className="muted">{tr("Newest first. Setup, tool discovery and diagnostic checks are excluded from call statistics.")}</p>
        <div className="activity-events">
          {rows.map((e, i) => <div key={i}>
            <time>{time(e)}</time> · {client(e)} · <strong>{e.operation}</strong> · {ms(e.duration_us)} ·
            <b style={{ color: e.error ? "var(--err)" : "var(--ok)" }}> {e.error ?? "OK"}</b>
            <div>{e.project ?? tr("No project selected")}</div>
          </div>)}
        </div>
      </details>
    </>}
  </section>;
}
