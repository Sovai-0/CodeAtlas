import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import { FirstRun } from "./FirstRun";
import type * as T from "./types";

import { IntegrationReview, applyChange, type Reviewed, type Task } from "./IntegrationReview";
const READ_TIMEOUT_MS = 10_000;
type Failure = { task: Task; reason: string };
const clientTask = (c:T.AgentClientStatus):Task => ({kind:"mcp",target:c.id,label:c.label,remove:false});
const guideTask = (g:T.GlobalGuideStatus):Task => ({kind:"global",target:g.id,label:g.label+" guide",remove:false});
const pathTask:Task = {kind:"path",target:"cli",label:"CLI PATH",remove:false};

const configLabels = {
  missing: "Missing", recognized: "Recognized", disabled: "Disabled",
  conflict: "Conflict", error: "Read or parse error",
};

function serverMessage(result: T.ServerCheck) {
  if (result.state === "timeout") return `Timeout after ${result.ms} ms · ${result.binary}`;
  const hint = result.count === 0 ? " · Open an indexed project or build the index." : "";
  return `Responding · v${result.version} · ${result.count} tools · ${result.ms} ms · ${result.binary}${hint}`;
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
        setReadError("Reading settings timed out after 10 seconds.");
      }, READ_TIMEOUT_MS);
      try {
        const data = await api.setupStatus();
        if (active) setInfo(data);
      } catch (error) {
        if (active) setReadError(errMsg(error) || "Unknown read error");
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
      setChecks(old => ({ ...old, [client.id]: "Error · " + errMsg(error) }));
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

  async function copySnippet(client: T.AgentClientStatus) {
    try {
      await navigator.clipboard.writeText(client.snippet);
      setCopy({ message: "Copied " + client.label + " snippet", failed: false });
    } catch (error) {
      setCopy({ message: "Could not copy snippet. " + errMsg(error), failed: true });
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
          <h3 id="connect-title">Connect MCP Agents &amp; CLI</h3>
          <p className="muted">One global <code>codeatlas serve</code> entry works across your indexed repositories.</p>
        </div>
        <button className="x" onClick={onClose} aria-label="Close">×</button>
      </div>

      <div className="setup-feedback">
        {review && <IntegrationReview tasks={review} onCancel={() => setReview(undefined)} onApply={apply} />}
        {writing ? <p role="status">Saving settings… Closing this window won’t cancel the write.</p> :
          reading && <p role="status">{info ? "Updating settings… Showing the last known status." : "Inspecting local agent configurations…"}</p>}
        {readError && <div className="setup-error" role="alert">
          <b>Could not read settings</b>
          <p>{readError}</p>
          {info && <p>Showing previous results. They may be out of date.</p>}
          <button onClick={refresh}>Retry</button>
          <button onClick={onClose}>Close</button>
        </div>}
        {success.length > 0 && <div role="status" className="toast-banner">{success.join(" · ")}</div>}
        {failures.length > 0 && <div className="setup-error" role="alert">
          <b>Could not save settings</b>
          {failures.map(({ task, reason }) => <p key={task.label}>{task.label} — {reason}</p>)}
          <button disabled={busy} onClick={() => void write(failures.map(f => f.task), success)}>Retry failed</button>
        </div>}
        {copy && <div role={copy.failed ? "alert" : "status"} className={copy.failed ? "setup-error" : "toast-banner"}>{copy.message}</div>}
      </div>

      {info && (
        <div className="modal-body">
          <FirstRun root={root} indexed={indexed} responding={responding && !writing && !reading && !readError} />
          <div className="setup-section">
            <div className="setup-top">
              <div>
                <b>CLI in Terminal PATH (optional)</b>
                <span className="muted block-span">{info.path.install_entry}</span>
              </div>
              <div className="repo-card-btns">
                <span className={`repo-badge ${info.path.in_path ? "ok" : "off"}`}>
                  <i className={`mini-dot ${info.path.in_path ? "ok" : "off"}`} />
                  {info.path.in_path ? "in PATH" : "not in PATH"}
                </span>
                <button disabled={busy} onClick={() => void write([pathTask])}>
                  {info.path.in_path ? "Verify PATH" : "Add CLI to PATH"}
                </button>
                <button disabled={busy} onClick={() => write([{...pathTask,remove:true}])}>Remove from PATH</button>
              </div>
            </div>
            {info.path.hint && <p className="muted">{info.path.hint}</p>}
          </div>

          <div className="sec-head">
            <h4>MCP Coding Agents</h4>
            <button className="mini-btn" disabled={busy} onClick={refresh}>Reload settings</button>
            <button className="primary mini-btn" disabled={busy || !detectedClients.length}
              onClick={() => void write(detectedClients.map(clientTask))}>
              Connect all detected
            </button>
          </div>
          <p className="muted mcp-details">
            {root ? <>Check the bundled server in <code>{root}</code>. </> : "Open a project to check the server. "}
            This check does not confirm agent activity. Restart the client, start a new session
            and ask “Use atlas_context to find the entry point in this project.”
          </p>
          <div className="agent-list">
            {info.clients.map((c) => (
              <div className="agent-row mcp-row" key={c.id}>
                <div className="agent-meta">
                  <div className="recent-title">
                    <i className={`mini-dot ${c.configured ? "ok" : c.detected ? "busy" : "off"}`} />
                    <b>{c.label}</b>
                    <span className="tag">{c.format.toUpperCase()}</span>
                    <span className="muted">{c.detected ? "Detected" : "Not detected"}</span>
                  </div>
                  <span className="muted block-span" title={c.config_path}>{c.config_path}</span>
                  <div className="mcp-details">
                    <div>Configuration · {configLabels[c.config?.state ?? "error"]}</div>
                    {c.config?.via_path && <div>Desktop PATH · {c.config.resolved ?? "Not found"}. Agent PATH may differ.</div>}
                    <div role="status">Server · {checking === c.id ? "Checking…" : checks[c.id] ?? "Not checked"}</div>
                  </div>
                </div>
                <div className="repo-card-btns">
                  <button disabled={busy} onClick={() => void copySnippet(c)}>Copy</button>
                  {!c.detected && <small>Copy for manual setup</small>}
                  {c.detected && c.config?.state === "missing" && <button className="primary" disabled={busy}
                    onClick={() => write([clientTask(c)])}>Connect</button>}
                  {c.detected && c.config?.state !== "missing" && <button disabled={busy}
                    onClick={() => write([{...clientTask(c),remove:true}])}>{c.configured ? "Disconnect" : "Compare"}</button>}
                  {c.configured && <button className="primary" disabled={busy || !root}
                    onClick={() => void checkServer(c)}>Check server</button>}
                </div>
              </div>
            ))}
          </div>

          <div className="sec-head">
            <h4>Global Agent Workflow Rules (optional)</h4>
            <button className="mini-btn" disabled={busy || !detectedGuides.length}
              onClick={() => void write(detectedGuides.map(guideTask))}>
              Add to all detected
            </button>
          </div>
          <div className="agent-list">
            {info.global_guides.map((g) => (
              <div className="agent-row" key={g.id}>
                <div className="agent-meta">
                  <div className="recent-title">
                    <i className={`mini-dot ${g.installed ? "ok" : g.detected ? "busy" : "off"}`} />
                    <b>{g.label}</b>
                  </div>
                  <span className="muted block-span">{g.path}</span>
                </div>
                <div className="repo-card-btns">
                  <button disabled={busy} onClick={() => void write([guideTask(g)])}>
                    {g.installed ? "Review block" : "Add block"}
                  </button>
                  {g.installed && <button disabled={busy} onClick={() => write([{...guideTask(g),remove:true}])}>Remove block</button>}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </dialog>
  );
}
