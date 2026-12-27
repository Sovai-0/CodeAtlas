import { tr } from "./i18n";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import { FirstRun } from "./FirstRun";
import { ProjectPath } from "./ProjectPath";
import type * as T from "./types";

import { IntegrationReview, applyChange, type Reviewed, type Task } from "./IntegrationReview";
const READ_TIMEOUT_MS = 10_000;
type Failure = { task: Task; reason: string };
const clientTask = (c:T.AgentClientStatus):Task => ({kind:"mcp",target:c.id,label:c.label,remove:false});
const guideTask = (g:T.GlobalGuideStatus):Task => ({kind:"global",target:g.id,label:g.label+tr(" guide"),remove:false});
const pathTask:Task = {kind:"path",target:"cli",label:"CLI PATH",remove:false};

const configLabels = {
  missing: "Missing", recognized: "Recognized", disabled: "Disabled",
  conflict: "Conflict", error: "Read or parse error",
};

function serverMessage(result: T.ServerCheck) {
  if (result.state === "timeout") return `${tr("Timeout after")} ${result.ms} ${tr("ms")} · ${result.binary}`;
  const hint = result.count === 0 ? tr(" · Open an indexed project or build the index.") : "";
  return `${tr("Responding")} · v${result.version} · ${result.count} ${tr("tools")} · ${result.ms} ${tr("ms")} · ${result.binary}${hint}`;
}

function ClientActions({ label, children }: { label: string; children: React.ReactNode }) {
  const [open, setOpen] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);
  const options = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (open) options.current?.scrollIntoView({ block: "nearest" });
  }, [open]);
  const close = () => {
    setOpen(false);
    toggle.current?.focus();
  };
  return <div className="client-actions" onBlur={event => {
    if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
  }} onKeyDown={event => {
    if (open && event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  }}>
    <button ref={toggle} aria-label={tr("Actions for") + " " + label} aria-expanded={open}
      onClick={() => { toggle.current?.focus(); setOpen(!open); }}>•••</button>
    {open && <div ref={options} className="client-options" onMouseDown={event => event.preventDefault()} onClick={event => {
      if (event.target instanceof HTMLButtonElement && !event.target.disabled) close();
    }}>{children}</div>}
  </div>;
}

export function ConnectAgentsModal({ onClose, pending, root, indexed }: {
  indexed: boolean;
  root: string | null;
  onClose: () => void;
  pending: React.MutableRefObject<Promise<unknown> | null>;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [info, setInfo] = useState<T.SetupOverview | null>(null);
  const [reading, setReading] = useState(true);
  const [readError, setReadError] = useState("");
  const [reload, setReload] = useState(0);
  const [writing, setWriting] = useState(!!pending.current);
  const [checking, setChecking] = useState("");
  const [checks, setChecks] = useState<Record<string, string>>({});
  const [responding, setResponding] = useState(false);
  const [success, setSuccess] = useState<string[]>([]);
  const [failures, setFailures] = useState<Failure[]>([]);
  const [copy, setCopy] = useState<{ message: string; failed: boolean }>();

  useLayoutEffect(() => {
    const node = dialog.current!;
    const opener = document.activeElement;
    node.showModal();
    return () => {
      node.close();
      if (opener instanceof HTMLElement) opener.focus();
    };
  }, []);

  useEffect(() => {
    let active = true;
    let timer: number;
    async function read() {
      // Reopening during a save must not race the write or replay its notifications.
      await pending.current;
      if (!active) return;
      setWriting(false);
      timer = window.setTimeout(() => {
        active = false;
        setReading(false);
        setReadError(tr("Reading settings timed out after 10 seconds."));
      }, READ_TIMEOUT_MS);
      try {
        const data = await api.setupStatus();
        if (active) setInfo(data);
      } catch (error) {
        if (active) setReadError(errMsg(error) || tr("Unknown read error"));
      } finally {
        clearTimeout(timer);
        if (active) setReading(false);
      }
    }
    void read();
    return () => { active = false; clearTimeout(timer); };
  }, [reload, pending]);

  function refresh() {
    setResponding(false);
    setChecks({});
    setReadError("");
    setReading(true);
    setReload(n => n + 1);
  }

  async function checkServer(client: T.AgentClientStatus) {
    if (!client.config || !root || checking) return;
    setChecking(client.id);
    setResponding(false);
    try {
      const result = await api.checkServer(client.id, client.config.revision);
      setResponding(result.state === "responding");
      setChecks(old => ({ ...old, [client.id]: serverMessage(result) }));
    } catch (error) {
      setChecks(old => ({ ...old, [client.id]: tr("Error · ") + errMsg(error) }));
    } finally {
      setChecking("");
    }
  }

  // Only recheck files with visible results. Avoid polling guides or the system PATH settings.
  useEffect(() => {
    if (!info || writing || reading || checking || readError || !Object.keys(checks).length) return;
    let active = true;
    let timer: number;
    async function revalidate() {
      try {
        for (const id of Object.keys(checks)) {
          const previous = info?.clients.find(c => c.id === id)?.config;
          const current = await api.clientConfig(id);
          if (!active) return;
          if (previous?.revision !== current.revision || previous.state !== current.state ||
              previous.resolved !== current.resolved) {
            refresh();
            return;
          }
        }
        timer = window.setTimeout(revalidate, 3000);
      } catch {
        if (active) refresh();
      }
    }
    timer = window.setTimeout(revalidate, 3000);
    return () => { active = false; clearTimeout(timer); };
  }, [info, writing, reading, checking, readError, checks]);

  const [review,setReview] = useState<Task[]>();
  function write(tasks: Task[], completed: string[] = []) {
    setSuccess(completed); setFailures([]); setCopy(undefined); setReview(tasks);
  }
  async function apply(tasks: Reviewed[]) {
    const completed = success;
    setReview(undefined);
    if (pending.current || !tasks.length) return;
    setResponding(false);
    setChecks({});
    setWriting(true);
    setCopy(undefined);
    setFailures([]);
    setSuccess(completed);
    const work = Promise.allSettled(tasks.map(applyChange));
    pending.current = work;
    const results = await work;
    pending.current = null;
    if (!dialog.current) return;
    const done = [...completed];
    const failed: Failure[] = [];
    results.forEach((result, index) => {
      if (result.status === "fulfilled") done.push(result.value);
      else {
        const {label,kind,target,remove} = tasks[index];
        failed.push({ task: {label,kind,target,remove}, reason: errMsg(result.reason) });
      }
    });
    setSuccess(done);
    setFailures(failed);
    setWriting(false);
    refresh();
  }

  async function copyClient(client: T.AgentClientStatus, path = false) {
    try {
      await navigator.clipboard.writeText(path ? client.config_path : client.snippet);
      setCopy({ message: path ? tr("Copied") + " · " + client.label : tr("Copied ") + client.label + tr(" snippet"), failed: false });
    } catch (error) {
      setCopy({ message: tr("Copy failed") + " · " + errMsg(error), failed: true });
    }
  }

  function keepFocus(event: React.KeyboardEvent<HTMLDialogElement>) {
    if (event.key !== "Tab") return;
    const buttons = event.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled");
    const first = buttons[0], last = buttons[buttons.length - 1];
    if (!event.currentTarget.contains(document.activeElement) ||
        document.activeElement === (event.shiftKey ? first : last)) {
      event.preventDefault();
      (event.shiftKey ? last : first).focus();
    }
  }

  const busy = reading || writing || !!readError || !!checking || !!review;
  const detectedClients = info?.clients.filter(c => c.detected && c.config?.state === "missing") ?? [];
  const detectedGuides = info?.global_guides.filter(g => g.detected) ?? [];

  return (
    <dialog ref={dialog} className="modal-card" aria-labelledby="connect-title"
      onCancel={e => { e.preventDefault(); onClose(); }} onKeyDown={keepFocus}
      onClick={e => {
        if (e.target !== e.currentTarget) return;
        const rect = e.currentTarget.getBoundingClientRect();
        if (e.clientX < rect.left || e.clientX > rect.right || e.clientY < rect.top || e.clientY > rect.bottom) onClose();
      }}>
      <div className="modal-head">
        <div>
          <h3 id="connect-title">{tr("Connect MCP Agents & CLI")}</h3>
          <p className="muted">{tr("One global")} <code>codeatlas serve</code> {tr("entry works across your indexed repositories.")}</p>
        </div>
        <button className="x" onClick={onClose} aria-label={tr("Close")}>×</button>
      </div>

      <div className="setup-feedback">
        {review && <IntegrationReview tasks={review} onCancel={() => setReview(undefined)} onApply={apply} />}
        {writing ? <p role="status">{tr("Saving settings… Closing this window won’t cancel the write.")}</p> :
          reading && <p role="status">{info ? tr("Updating settings… Showing the last known status.") : tr("Inspecting local agent configurations…")}</p>}
        {readError && <div className="setup-error" role="alert">
          <b>{tr("Could not read settings")}</b>
          <p>{readError}</p>
          {info && <p>{tr("Showing previous results. They may be out of date.")}</p>}
          <button onClick={refresh}>{tr("Retry")}</button>
          <button onClick={onClose}>{tr("Close")}</button>
        </div>}
        {success.length > 0 && <div role="status" className="toast-banner">{success.join(" · ")}</div>}
        {failures.length > 0 && <div className="setup-error" role="alert">
          <b>{tr("Could not save settings")}</b>
          {failures.map(({ task, reason }) => <p key={task.label}>{task.label} — {reason}</p>)}
          <button disabled={busy} onClick={() => void write(failures.map(f => f.task), success)}>{tr("Retry failed")}</button>
        </div>}
        {copy && <div role={copy.failed ? "alert" : "status"} className={copy.failed ? "setup-error" : "toast-banner"}>{copy.message}</div>}
      </div>

      {info && (
        <div className="modal-body">
          <FirstRun root={root} indexed={indexed} responding={responding && !writing && !reading && !readError} />
          <div className="setup-section">
            <div className="setup-top">
              <div>
                <b>{tr("CLI in Terminal PATH (optional)")}</b>
                {info.path.install_entry && <ProjectPath path={info.path.install_entry} />}
              </div>
              <div className="repo-card-btns">
                <span className={`repo-badge ${info.path.in_path ? "ok" : "off"}`}>
                  <i className={`mini-dot ${info.path.in_path ? "ok" : "off"}`} />
                  {info.path.in_path ? tr("in PATH") : tr("not in PATH")}
                </span>
                <button disabled={busy} onClick={() => void write([{...pathTask,label:tr(pathTask.label)}])}>
                  {info.path.in_path ? tr("Verify PATH") : tr("Add CLI to PATH")}
                </button>
                <button disabled={busy} onClick={() => write([{...pathTask,label:tr(pathTask.label),remove:true}])}>{tr("Remove from PATH")}</button>
              </div>
            </div>
            {info.path.hint && <p className="muted">{info.path.hint}</p>}
          </div>

          <div className="sec-head">
            <h4>{tr("MCP Coding Agents")}</h4>
            <button className="mini-btn" disabled={busy} onClick={refresh}>{tr("Reload settings")}</button>
            <button className="primary mini-btn" disabled={busy || !detectedClients.length}
              onClick={() => void write(detectedClients.map(clientTask))}>
              {tr("Connect all detected")}
            </button>
          </div>
          <p className="muted mcp-details">
            {root ? <>{tr("Check the bundled server in")} <code>{root}</code>. </> : tr("Open a repository graph to check the server.") + " "}
            {tr("To verify agent activity, restart the client and ask in a new chat: “Use atlas_context to find the entry point in this project.”")}
          </p>
          <div className="agent-list">
            {info.clients.map((c) => (
              <div className="agent-row mcp-row" key={c.id}>
                <div className="agent-meta">
                  <div className="client-title">
                    <i className={`mini-dot ${c.configured ? "ok" : c.detected ? "busy" : "off"}`} />
                    <b>{c.label}</b>
                    <span className="tag">{c.format.toUpperCase()}</span>
                    <span className="muted">{c.detected ? tr("Detected") : tr("Not detected")}</span>
                  </div>
                  <div className="client-path muted" title={c.config_path}>{c.config_path}</div>
                  <div className="mcp-details">
                    <div>{tr("Configuration ·")} {tr(configLabels[c.config?.state ?? "error"])}</div>
                    {c.config?.via_path && <div>{tr("Desktop PATH ·")} {c.config.resolved ?? tr("Not found")}{tr(". Agent PATH may differ.")}</div>}
                    <div role="status">{tr("Server ·")} {checking === c.id ? tr("Checking…") : checks[c.id] ?? tr("Not checked")}</div>
                  </div>
                </div>
                <ClientActions label={c.label}>
                  <button onClick={() => void copyClient(c, true)}>{tr("Copy path")}</button>
                  <button onClick={() => void copyClient(c)}>{tr("Copy configuration")}</button>
                  {c.detected && c.config?.state === "missing" && <button disabled={busy}
                    onClick={() => write([clientTask(c)])}>{tr("Connect")}</button>}
                  {c.detected && c.config?.state !== "missing" && <button disabled={busy}
                    onClick={() => write([{...clientTask(c),remove:true}])}>{c.configured ? tr("Disconnect") : tr("Compare")}</button>}
                  {c.configured && <button disabled={busy || !root}
                    onClick={() => void checkServer(c)}>{tr("Check server")}</button>}
                  {c.configured && !root && <small>{tr("Open a repository graph to check the server.")}</small>}
                </ClientActions>
              </div>
            ))}
          </div>

          <div className="sec-head">
            <h4>{tr("Global Agent Workflow Rules (optional)")}</h4>
            <button className="mini-btn" disabled={busy || !detectedGuides.length}
              onClick={() => void write(detectedGuides.map(guideTask))}>
              {tr("Add to all detected")}
            </button>
          </div>
          <div className="agent-list">
            {info.global_guides.map((g) => (
              <div className="agent-row" key={g.id}>
                <div className="agent-meta">
                  <div className="recent-title">
                    <i className={`mini-dot ${g.installed ? "ok" : g.detected ? "busy" : "off"}`} />
                    <b>{g.label}</b>
                    <span className="muted">{g.installed ? tr("Installed") : g.detected ? tr("Detected") : tr("Not detected")}</span>
                  </div>
                  {g.path && <ProjectPath path={g.path} />}
                </div>
                <div className="repo-card-btns">
                  <button disabled={busy} onClick={() => void write([guideTask(g)])}>
                    {g.installed ? tr("Review block") : tr("Add block")}
                  </button>
                  {g.installed && <button disabled={busy} onClick={() => write([{...guideTask(g),remove:true}])}>{tr("Remove block")}</button>}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </dialog>
  );
}
