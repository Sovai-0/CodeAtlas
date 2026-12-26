import { tr, locale } from "./i18n";
import { useEffect, useRef, useState } from "react";
import { api, errMsg } from "./api";
import type { ContextResult, GraphNode, SearchHit } from "./types";

export function validNumber(raw: string, min: number, max: number, step: number) {
  const n = Number(raw);
  return /^\d+$/.test(raw) && n >= min && n <= max && (n - min) % step === 0;
}

type Request = { id: number; project: string; query: string; budget?: number; revision?: number };
type Result = Request & { hits: SearchHit[]; context?: ContextResult };
type Props = {
  mode: "search" | "context"; root: string; active: boolean; revision?: number;
  selected?: string; onPick: (node: GraphNode) => void;
};

function CopyResult({ result }: { result: ContextResult }) {
  const [pending, setPending] = useState(false);
  const [notice, setNotice] = useState("");
  const [manual, setManual] = useState("");
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => setNotice(""), 2000);
    return () => clearTimeout(timer);
  }, [notice]);

  async function copy(format: "ACF" | "JSON") {
    const text = format === "ACF" ? result.acf : JSON.stringify(result, null, 2);
    if (!text || pending) return;
    setPending(true);
    setNotice("");
    setManual("");
    try {
      await navigator.clipboard.writeText(text);
      setNotice(tr("Copied"));
    } catch {
      setManual(text);
    } finally { setPending(false); }
  }
  return <>
    <div className="query-actions">
      {result.acf && <button disabled={pending} onClick={() => void copy("ACF")}>{tr("Copy ACF")}</button>}
      <button disabled={pending} onClick={() => void copy("JSON")}>{tr("Copy JSON")}</button>
      <span role="status">{pending ? tr("Copying…") : notice}</span>
    </div>
    {manual && <label>{tr("Clipboard unavailable. Select and copy manually.")}
      <textarea className="code manual-copy" readOnly rows={5} value={manual} onFocus={e => e.target.select()} />
    </label>}
  </>;
}

function weak(hit: SearchHit) {
  return !!hit.reason && hit.reason.split("+").every(part => ["sem", "graph", "memory"].includes(part));
}

function ExactLookup({ root, onPick }: Pick<Props, "root" | "onPick">) {
  const [name, setName] = useState("");
  const [matches, setMatches] = useState<SearchHit[]>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function lookup() {
    if (busy || !name.trim()) return;
    setBusy(true);
    setError("");
    try { setMatches(await api.search(root, name.trim(), 30, true)); }
    catch (e) { setError(errMsg(e)); }
    finally { setBusy(false); }
  }
  return <div className="notice">
    {tr("Weak evidence. Check the suggested lines or refine the query with a file or symbol name.")}
    <form className="query-actions" onSubmit={e => { e.preventDefault(); void lookup(); }}>
      <input aria-label={tr("Exact symbol name")} placeholder={tr("Exact symbol name")} value={name} disabled={busy}
        onChange={e => { setName(e.target.value); setMatches(undefined); setError(""); }} />
      <button disabled={busy || !name.trim()}>{busy ? tr("Searching…") : tr("Find exact symbol")}</button>
    </form>
    {error && <span role="alert">{error}</span>}
    {matches?.length === 0 && <span>{tr("No exact match.")}</span>}
    {matches?.map(({ node }) => <button key={node.id} onClick={() => onPick(node)}>
      {node.name} · {node.span.path}:{node.span.start_line}
    </button>)}
  </div>;
}

// One mounted pane per mode and project. Hiding it preserves scroll and pending work.
export function QueryPane({ mode, root, active, revision, selected, onPick }: Props) {
  const build = mode === "context";
  const [text, setText] = useState("");
  const [budget, setBudget] = useState("1200");
  const [result, setResult] = useState<Result>();
  const [failure, setFailure] = useState<{ request: Request; message: string }>();
  const [pending, setPending] = useState<Request>();
  const latest = useRef<Request>();
  const sequence = useRef(0);
  const input = useRef<HTMLInputElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (active) input.current?.focus({ preventScroll: true });
  }, [active]);

  const valid = !build || validNumber(budget, 250, 100000, 50);
  const query = text.trim();
  const limit = build ? Number(budget) : undefined;
  const matches = (r?: Request) => r?.query === query && r.budget === limit;
  const disabled = !valid || !query || matches(pending);

  async function run() {
    if (disabled || matches(latest.current)) return;
    const request = { id: ++sequence.current, project: root, query, budget: limit, revision };
    latest.current = request;
    setPending(request);
    setFailure(undefined);
    try {
      const response = build ? await api.context(root, query, Number(budget)) : await api.search(root, query);
      if (latest.current?.id !== request.id) return;
      setResult(Array.isArray(response)
        ? { ...request, hits: response }
        : { ...request, hits: response.hits, context: response, revision: response.revision });
      if (scroll.current) scroll.current.scrollTop = 0;
    } catch (e) {
      if (latest.current?.id === request.id) setFailure({ request, message: errMsg(e) });
    } finally {
      if (latest.current?.id === request.id) {
        latest.current = undefined;
        setPending(undefined);
      }
    }
  }

  const shown = result?.project === root ? result : undefined;
  const context = shown?.context;
  const stale = context?.stale || (shown && revision !== undefined && shown.revision !== revision);
  const action = failure && matches(failure.request) ? tr("Retry") :
    stale && matches(shown) ? tr("Refresh") : build ? tr("Build") : tr("Search");
  return <div className="scroll query-pane" hidden={!active} ref={scroll} aria-label={tr(mode)}>
    <form className="toolbar" onSubmit={e => { e.preventDefault(); void run(); }}>
      <input ref={input} className="grow" aria-label={build ? tr("Context task") : tr("Search query")}
        placeholder={build ? tr("Describe the task or symptom (any language)…") : tr("Search symbols and files…")}
        autoComplete="off" value={text} onChange={e => setText(e.target.value)} />
      {build && <label>{tr("BPE budget")} <input type="number" min={250} max={100000} step={50} required
        value={budget} onChange={e => setBudget(e.target.value)} /></label>}
      <button type="submit" className="primary" disabled={disabled}>{action}</button>
    </form>
    {!valid && <div className="notice">{tr("Use a budget from 250 to 100,000 in steps of 50.")}</div>}
    {pending && <div role="status" className="notice">{build ? tr("Building") : tr("Searching")} “{pending.query}”…</div>}
    {failure && <div role="alert" className="error">“{failure.request.query}” · {failure.message}</div>}
    {shown && <>
      <div className="pad">
        <strong>{tr("Results for “")}{shown.query}”</strong>
        {!matches(shown) && <span className="tag">{tr("Earlier input")}</span>}
        {shown.revision !== undefined && <span className="muted"> {tr("· rev")} {shown.revision}</span>}
        {stale && <div className="notice">{tr("Index changed. Refresh this result before using it.")}{" "}
          {!matches(shown) && <button onClick={() => {
            setText(shown.query);
            if (shown.budget !== undefined) setBudget(String(shown.budget));
          }}>{tr("Restore input")}</button>}
        </div>}
        {context && <>
          <p className="muted">{context.estimated_tokens}/{context.max_tokens} {tr("BPE tokens (")}{context.level ?? "L2"} ACF) · {context.hits.length} {tr("targets ·")} {new Date(context.indexed_at * 1000).toLocaleString(locale)}</p>
          <CopyResult key={shown.id} result={context} />
          {context.acf && <details open><summary><b>{tr("Compact Agent Payload (ACF)")}</b></summary>
            <pre className="code"><code>{context.acf}</code></pre></details>}
        </>}
        {!shown.hits.length && <p>{tr("No results.")}</p>}
        {shown.hits.length > 0 && <p className="muted">{tr("1.00 marks the highest relative score for this query. Scores are not probabilities.")}</p>}
        {shown.hits[0] && weak(shown.hits[0]) && <ExactLookup key={shown.id} root={root} onPick={onPick} />}
      </div>
      {shown.hits.map(h => <button key={h.node.id} className="hit" aria-pressed={h.node.id === selected}
        onClick={() => onPick({ ...h.node, span: h.evidence })}>
        <b>{h.node.name}</b><span className="tag">{h.node.kind}</span>
        <span className="muted">{h.evidence.path}:{h.evidence.start_line}</span>
        <code>{h.snippet}</code><em>{h.score?.toFixed(2)} · {h.reason?.split("+").map(part =>
          ({ sem: tr("semantic similarity"), bm25: tr("text match"), graph: tr("graph link"), symbol: "symbol", exact: tr("exact match"), event: tr("event and action") } as Record<string, string>)[part] ?? part
        ).join(" + ")}</em>{weak(h) && <span className="tag">{tr("Weak evidence")}</span>}
      </button>)}
    </>}
  </div>;
}
