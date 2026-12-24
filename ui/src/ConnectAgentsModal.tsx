import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import type * as T from "./types";

const READ_TIMEOUT_MS = 10_000;

type Task = { label: string; run: () => Promise<string> };
type Failure = { task: Task; reason: string };

const clientTask = (client: T.AgentClientStatus): Task => ({
  label: client.label,
  async run() {
    const [result] = await api.connectClients(client.id);
    if (!result?.configured) throw new Error("Configuration could not be verified.");
    return client.label + (result.updated ? " configured" : " already configured");
  },
});

const guideTask = (guide: T.GlobalGuideStatus): Task => ({
  label: guide.label + " guide",
  async run() {
    const [result] = await api.installGlobalGuide(guide.id);
    if (!result) throw new Error("No guide was found.");
    return guide.label + (result.updated ? " guide updated" : " guide already current");
  },
});

const pathTask: Task = {
  label: "CLI PATH",
  async run() {
    const result = await api.addCliToPath();
    return result.hint || (result.updated ? "Added CLI to PATH" : "CLI is already in PATH");
  },
};

export function ConnectAgentsModal({ onClose, pending }: {
  onClose: () => void;
  pending: React.MutableRefObject<Promise<unknown> | null>;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [info, setInfo] = useState<T.SetupOverview | null>(null);
  const [reading, setReading] = useState(true);
  const [readError, setReadError] = useState("");
  const [reload, setReload] = useState(0);
  const [writing, setWriting] = useState(!!pending.current);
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
    setReadError("");
    setReading(true);
    setReload(n => n + 1);
  }

  async function write(tasks: Task[], completed: string[] = []) {
    if (pending.current || !tasks.length) return;
    setWriting(true);
    setCopy(undefined);
    setFailures([]);
    setSuccess(completed);
    const work = Promise.allSettled(tasks.map(task => task.run()));
    pending.current = work;
    const results = await work;
    pending.current = null;
    if (!dialog.current) return;
    const done = [...completed];
    const failed: Failure[] = [];
    results.forEach((result, index) => {
      if (result.status === "fulfilled") done.push(result.value);
      else failed.push({ task: tasks[index], reason: errMsg(result.reason) });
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

  const busy = reading || writing || !!readError;
  const detectedClients = info?.clients.filter(c => c.detected) ?? [];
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
          <div className="setup-section">
            <div className="setup-top">
              <div>
                <b>CLI in Terminal PATH</b>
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
              </div>
            </div>
            {info.path.hint && <p className="muted">{info.path.hint}</p>}
          </div>

          <div className="sec-head">
            <h4>MCP Coding Agents</h4>
            <button className="primary mini-btn" disabled={busy || !detectedClients.length}
              onClick={() => void write(detectedClients.map(clientTask))}>
              Connect all detected
            </button>
          </div>
          <div className="agent-list">
            {info.clients.map((c) => (
              <div className="agent-row" key={c.id}>
                <div className="agent-meta">
                  <div className="recent-title">
                    <i className={`mini-dot ${c.configured ? "ok" : c.detected ? "busy" : "off"}`} />
                    <b>{c.label}</b>
                    <span className="tag">{c.format.toUpperCase()}</span>
                    <span className="muted">
                      {c.configured ? "Configured" : c.detected ? "Detected" : "Not detected"}
                    </span>
                  </div>
                  <span className="muted block-span">{c.config_path}</span>
                </div>
                <div className="repo-card-btns">
                  <button disabled={busy} onClick={() => void copySnippet(c)}>Copy</button>
                  <button className={c.configured ? "" : "primary"} disabled={busy}
                    onClick={() => void write([clientTask(c)])}>
                    {c.configured ? "Refresh" : "Connect"}
                  </button>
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
                    {g.installed ? "Update block" : "Add block"}
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </dialog>
  );
}
