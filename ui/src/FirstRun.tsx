import { tr, locale } from "./i18n";
import { useEffect, useState } from "react";
import { api, errMsg } from "./api";

export function VectorSetting({ project, busy }: { project: string; busy: boolean }) {
  const [mode, setMode] = useState<Awaited<ReturnType<typeof api.vectors>>>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    api.vectors(project).then(value => { if (active) setMode(value); })
      .catch(e => { if (active) setError(errMsg(e)); });
    return () => { active = false; };
  }, [project]);
  async function change(enabled: boolean) {
    setPending(true);
    setError("");
    try { setMode(await api.vectors(project, enabled)); }
    catch (e) { setError(errMsg(e)); }
    finally { setPending(false); }
  }
  return <div>
    <label className="switch">
      <input type="checkbox" checked={mode?.stable ?? false}
        disabled={pending || busy || !mode?.semantic}
        onChange={e => void change(e.target.checked)} />
      {tr("Stable symbol vectors")}
    </label>
    <p className="muted">{mode && !mode.semantic ? tr("Requires semantic search.") :
      tr("Changing this setting rebuilds symbol vectors once. Ranking and token use may change.")}</p>
    {error && <p role="alert">{error}</p>}
  </div>;
}

type Props = { root: string | null; indexed: boolean; responding: boolean };
export function FirstRun({ root, indexed, responding }: Props) {
  const [skip, setSkip] = useState(() => localStorage.getItem("skipFirstRun") === "1");
  const [activity, setActivity] = useState<string>();
  const [call, setCall] = useState(false);
  useEffect(() => {
    if (skip || !root) return;
    let active = true;
    let timer: number;
    async function read() {
      try {
        const log = await api.activity("read");
        if (!active) return;
        const event = log.enabled && log.events.filter(e => e.project === root &&
          e.operation.startsWith("atlas_") && !e.error && e.client && e.client !== "CodeAtlas")
          .sort((a, b) => b.time - a.time)[0];
        setCall(!!event);
        setActivity(!log.enabled ? tr("Recording off. Enable logging in Activity before testing.") :
          event ? [event.client, event.operation, new Date(event.time).toLocaleString(locale)].join(" · ") :
          tr("No successful call from a recognized client recorded for this project."));
      } catch {
        if (active) { setCall(false); setActivity(tr("Activity unavailable.")); }
      }
      if (active) timer = window.setTimeout(read, 4000);
    }
    void read();
    return () => { active = false; clearTimeout(timer); };
  }, [skip, root]);
  function toggle() {
    localStorage.setItem("skipFirstRun", skip ? "0" : "1");
    setSkip(!skip);
    setCall(false);
    setActivity(undefined);
  }
  if (skip) return <button onClick={toggle}>{tr("Show first steps")}</button>;
  return <section className="first-run" aria-label={tr("First steps")}>
    <div className="sec-head"><h4>{tr("First steps")}</h4><button onClick={toggle}>{tr("Skip")}</button></div>
    <ol>
      {[[indexed, tr("Project indexed")], [responding, tr("Server responding")], [call, tr("Agent call received")]].map(([ok, label]) =>
        <li key={String(label)} className={ok ? "done" : ""}>{ok ? "✓ " : "○ "}{label}</li>)}
    </ol>
    {!call && <p>{!root ? tr("Select a repository, wait for indexing and open its graph.") :
      !indexed ? tr("Wait for a ready index. If indexing fails, review the error and retry.") :
      tr("Choose a client, review Connect and use Check server. Restart the client and start a new chat.")}</p>}
    {root && <p className="muted">{activity ?? tr("Checking local activity…")}</p>}
  </section>;
}
